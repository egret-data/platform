//! The worker that reads what releases made earlier contain, and the marks a late merge leaves.
//! `tick` gets the time, so no test sleeps for a schedule.

mod common;

use chrono::{Duration, Utc};
use common::delivery::{ready, Contents, Rig};
use common::delivery_worker::{later, worker};
use uuid::Uuid;

fn secs(n: i64) -> Duration {
    Duration::seconds(n)
}

fn row(state: &str, reason: Option<&str>, set: Option<&[i32]>) -> Option<Contents> {
    Some(Contents {
        state: state.into(),
        reason: reason.map(Into::into),
        set: set.map(<[i32]>::to_vec),
    })
}

/// A pull request merged and heard, then released: the set is `[n]`.
async fn released(rig: &Rig) -> (i32, Uuid) {
    let (n, _) = rig.squash_on_host("a", Some(Utc::now()));
    rig.hear_merge(n).await;
    let release = rig.release(&rig.git.head()).await;
    assert_eq!(rig.contents(release).await, Some(ready(&[n])));
    (n, release)
}

#[tokio::test]
async fn a_pinned_old_release_is_filled() {
    let rig = Rig::new().await;
    let (n, pinned) = released(&rig).await;
    let other = rig.release(&rig.git.commit("more")).await;
    rig.forget(pinned).await;
    rig.forget(other).await;
    rig.pin(pinned).await;
    let (w, reader) = worker(&rig);
    assert!(w.tick(later(secs(1))).await);
    assert_eq!(rig.contents(pinned).await, Some(ready(&[n])));
    assert_eq!(rig.contents(other).await, None);
    assert!(!w.tick(later(secs(2))).await);
    assert_eq!(reader.calls(), 1);
}

#[tokio::test]
async fn one_clone_serves_all_releases_of_a_project() {
    let rig = Rig::new().await;
    let (n, first) = released(&rig).await;
    let mut releases = vec![first];
    for i in 1..30 {
        releases.push(rig.release(&rig.git.commit(&format!("c{i}"))).await);
    }
    for r in &releases {
        rig.forget(*r).await;
        rig.sql(
            "INSERT INTO dbt.release_contents (release_id, project_id, state, next_at) \
             SELECT id, project_id, 'due', now() FROM dbt.releases WHERE id = $1",
            *r,
        )
        .await;
    }
    let (w, reader) = worker(&rig);
    assert!(w.tick(later(secs(1))).await);
    assert_eq!(reader.calls(), 1);
    for r in releases {
        assert_eq!(rig.contents(r).await, Some(ready(&[n])));
    }
}

#[tokio::test]
async fn two_workers_make_one_clone() {
    let rig = Rig::new().await;
    let (n, first) = released(&rig).await;
    rig.make_due(first).await;
    let other = common::planning_links::add_project(&rig.fx, &rig.admin, "acme/other-shop").await;
    let (w, reader) = worker(&rig);
    let hold = reader.hold_next();
    let second = async {
        hold.entered().await;
        assert!(
            !w.tick(later(secs(1))).await,
            "a second clone of the project"
        );
        assert_eq!(reader.calls(), 1);
        // Another project is done while the first one is being read.
        let (s, r) = rig
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/releases", other.pid),
                Some(&rig.admin),
                true,
                &serde_json::json!({ "sha": rig.git.head() }).to_string(),
            )
            .await;
        assert!(s.is_success(), "{r}");
        let release: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        rig.make_due(release).await;
        assert!(w.tick(later(secs(2))).await);
        assert_eq!(reader.calls(), 2);
        assert_eq!(rig.contents(release).await, Some(ready(&[])));
        assert_eq!(rig.schedule(first).await.state, "due");
        hold.let_go();
    };
    let (a, ()) = tokio::join!(w.tick(later(secs(1))), second);
    assert!(a);
    assert_eq!(rig.contents(first).await, Some(ready(&[n])));
}

/// Two claims at the same moment: the first is stopped in the middle of its claim.
#[tokio::test]
async fn two_claims_at_once_make_one_clone() {
    let rig = Rig::new().await;
    let (_, release) = released(&rig).await;
    rig.make_due(release).await;
    let (w, reader) = worker(&rig);
    let mut hold = rig.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM dbt.release_contents FOR UPDATE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let second = async {
        for _ in 0..600 {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&rig.fx.db.pool)
            .await
            .unwrap();
            if waiting >= 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let other = tokio::time::timeout(std::time::Duration::from_secs(5), w.tick(later(secs(1))));
        let other = other.await;
        hold.commit().await.unwrap();
        other
    };
    let (first, other) = tokio::join!(w.tick(later(secs(1))), second);
    assert_eq!((first, other.ok()), (true, Some(false)));
    assert_eq!(reader.calls(), 1);
}

#[tokio::test]
async fn a_dead_worker_is_replaced() {
    let rig = Rig::new().await;
    let (n, release) = released(&rig).await;
    rig.make_due(release).await;
    let (w, reader) = worker(&rig);
    let hold = reader.hold_next();
    let second = async {
        hold.entered().await;
        assert!(!w.tick(later(secs(290))).await, "the lease holds");
        assert!(w.tick(later(secs(310))).await);
        assert_eq!(rig.contents(release).await, Some(ready(&[n])));
        rig.sql(
            "UPDATE dbt.release_contents SET change_requests = '{}' WHERE release_id = $1",
            release,
        )
        .await;
        hold.let_go();
    };
    tokio::join!(w.tick(later(secs(1))), second);
    assert_eq!(
        rig.contents(release).await,
        Some(ready(&[])),
        "a late write"
    );
}

#[tokio::test]
async fn retries_then_waits_a_day() {
    let rig = Rig::new().await;
    let (n, release) = released(&rig).await;
    rig.make_due(release).await;
    let (w, reader) = worker(&rig);
    reader.fail(true);
    let mut now = later(secs(1));
    for (i, minutes) in [1, 5, 30, 120].into_iter().enumerate() {
        assert!(w.tick(now).await, "try {}", i + 1);
        let s = rig.schedule(release).await;
        assert_eq!((s.state.as_str(), s.tries), ("due", i as i16 + 1));
        now += Duration::minutes(minutes);
        assert!(
            !w.tick(now - secs(1)).await,
            "too early after try {}",
            i + 1
        );
    }
    assert!(w.tick(now).await);
    let s = rig.schedule(release).await;
    assert_eq!(
        (s.state.as_str(), s.reason.as_deref(), s.tries),
        ("failed", Some("unreachable"), 5)
    );
    assert_eq!(
        rig.contents(release).await,
        row("failed", Some("unreachable"), Some(&[n]))
    );
    let day = now + Duration::days(1);
    assert!(
        !w.tick(day + secs(1)).await,
        "nothing runs it: no daily try"
    );
    assert_eq!(reader.calls(), 5);
    rig.pin(release).await;
    assert!(!w.tick(day - secs(1)).await);
    assert!(w.tick(day).await);
    let s = rig.schedule(release).await;
    assert_eq!((s.state.as_str(), s.tries), ("failed", 5));
    assert!(!w.tick(day + Duration::hours(23)).await);
    reader.fail(false);
    assert!(w.tick(day + Duration::days(1)).await);
    let s = rig.schedule(release).await;
    assert_eq!(
        (s.state.as_str(), s.reason, s.tries, s.next_at),
        ("ready", None, 0, None)
    );
}

#[tokio::test]
async fn the_old_set_stays_while_due_and_after_failure() {
    let rig = Rig::new().await;
    let (n, release) = released(&rig).await;
    rig.make_due(release).await;
    let (w, reader) = worker(&rig);
    reader.fail(true);
    assert!(w.tick(later(secs(1))).await);
    assert_eq!(rig.contents(release).await, row("due", None, Some(&[n])));
}

#[tokio::test]
async fn a_release_whose_commit_is_gone() {
    let rig = Rig::new().await;
    let (n, kept) = released(&rig).await;
    let before = rig.git.head();
    let gone = rig.release(&rig.git.commit("later removed")).await;
    rig.git.force_back(&before);
    rig.make_due(kept).await;
    rig.make_due(gone).await;
    let (w, reader) = worker(&rig);
    assert!(w.tick(later(secs(1))).await);
    assert_eq!(reader.calls(), 1);
    assert_eq!(rig.contents(kept).await, Some(ready(&[n])));
    assert_eq!(
        rig.contents(gone).await,
        row("failed", Some("commit_gone"), Some(&[n]))
    );
    assert!(!w.tick(later(Duration::days(2))).await);
}

#[tokio::test]
async fn a_history_over_the_limit_has_no_set() {
    let rig = Rig::new().await;
    for i in 0..5 {
        rig.git.commit(&format!("c{i}"));
    }
    let release = rig.release(&rig.git.head()).await;
    rig.forget(release).await;
    rig.pin(release).await;
    let (w, reader) = worker(&rig);
    reader
        .max_commits
        .store(5, std::sync::atomic::Ordering::SeqCst);
    assert!(w.tick(later(secs(1))).await);
    assert_eq!(
        rig.contents(release).await,
        row("failed", Some("history_too_long"), None)
    );
    assert!(!w.tick(later(Duration::days(2))).await, "not tried again");
}

#[tokio::test]
async fn a_merge_heard_after_the_release_is_added() {
    let rig = Rig::new().await;
    let (first, _) = released(&rig).await;
    let (n, _) = rig.squash_on_host("late", Some(Utc::now() - secs(60)));
    let release = rig.release(&rig.git.head()).await;
    assert_eq!(rig.contents(release).await, Some(ready(&[first])));
    rig.hear_merge(n).await;
    assert_eq!(
        rig.contents(release).await,
        row("due", None, Some(&[first]))
    );
    let (w, reader) = worker(&rig);
    assert!(
        !w.tick(later(secs(240))).await,
        "merges are gathered for 5 minutes"
    );
    assert!(w.tick(later(secs(301))).await);
    assert_eq!(reader.calls(), 1);
    assert_eq!(rig.contents(release).await, Some(ready(&[first, n])));
}

#[tokio::test]
async fn a_normal_merge_makes_no_clone() {
    let rig = Rig::new().await;
    let release = rig.release(&rig.git.head()).await;
    let (n, _) = rig.squash_on_host("a", Some(Utc::now() + Duration::hours(1)));
    rig.hear_merge(n).await;
    assert_eq!(rig.contents(release).await, Some(ready(&[])));
    let (w, reader) = worker(&rig);
    assert!(!w.tick(later(Duration::hours(2))).await);
    assert_eq!(reader.calls(), 0);
}

#[tokio::test]
async fn merges_within_five_minutes_share_one_clone() {
    let rig = Rig::new().await;
    let at = Some(Utc::now() - secs(60));
    let merged: Vec<i32> = ["a", "b", "c"]
        .into_iter()
        .map(|b| rig.squash_on_host(b, at).0)
        .collect();
    let release = rig.release(&rig.git.head()).await;
    rig.hear_merge(merged[0]).await;
    let first = rig.schedule(release).await.next_at;
    rig.hear_merge(merged[1]).await;
    rig.hear_merge(merged[2]).await;
    let s = rig.schedule(release).await;
    assert_eq!((s.marks, s.next_at), (3, first), "the wait does not move");
    let (w, reader) = worker(&rig);
    assert!(w.tick(later(secs(301))).await);
    assert!(!w.tick(later(secs(302))).await);
    assert_eq!(reader.calls(), 1);
    assert_eq!(rig.contents(release).await, Some(ready(&merged)));
}

#[tokio::test]
async fn a_merge_recorded_while_cloning_is_not_lost() {
    let rig = Rig::new().await;
    // Merged on the host before the release, heard only while the repository is being read.
    let (n, _) = rig.squash_on_host("a", Some(Utc::now() - secs(60)));
    let release = rig.release(&rig.git.head()).await;
    rig.make_due(release).await;
    let (w, reader) = worker(&rig);
    let hold = reader.hold_next();
    let merge = async {
        hold.entered().await;
        rig.hear_merge(n).await;
        hold.let_go();
    };
    tokio::join!(w.tick(later(secs(1))), merge);
    // Added, and read once more: what was cloned may be older than the merge.
    assert_eq!(rig.contents(release).await, row("due", None, Some(&[n])));
    assert!(w.tick(later(secs(301))).await);
    assert_eq!(rig.contents(release).await, Some(ready(&[n])));
}

#[tokio::test]
async fn a_late_merge_revives_a_failed_row() {
    let rig = Rig::new().await;
    let release = rig.release(&rig.git.head()).await;
    rig.sql(
        "UPDATE dbt.release_contents SET state = 'failed', reason = 'unreachable', tries = 5, \
         next_at = now() + interval '1 day' WHERE release_id = $1",
        release,
    )
    .await;
    let (n, _) = rig.squash_on_host("a", Some(Utc::now()));
    rig.hear_merge(n).await;
    let s = rig.schedule(release).await;
    assert_eq!((s.state.as_str(), s.reason, s.tries), ("due", None, 0));
    assert!(s.next_at.unwrap() < later(secs(301)));
}

#[tokio::test]
async fn a_replay_marks_nothing() {
    let rig = Rig::new().await;
    let release = rig.release(&rig.git.head()).await;
    let (n, _) = rig.squash_on_host("a", Some(Utc::now()));
    rig.hear_merge(n).await;
    assert_eq!(rig.schedule(release).await.marks, 1);
    rig.hear_merge(n).await;
    rig.edit(n, |pr| pr.title = "edited".into());
    let (s, b) = rig.deliver("edited", n, true).await;
    assert!(s.is_success(), "{b}");
    egret_dbt::reconcile_all(&rig.fx.state).await;
    assert_eq!(rig.schedule(release).await.marks, 1);
}

#[tokio::test]
async fn no_merge_time_marks_all() {
    let rig = Rig::new().await;
    let one = rig.release(&rig.git.head()).await;
    let two = rig.release(&rig.git.commit("more")).await;
    for r in [one, two] {
        rig.sql(
            "UPDATE dbt.releases SET created_at = now() - interval '30 days' WHERE id = $1",
            r,
        )
        .await;
    }
    let (n, _) = rig.squash_on_host("a", None);
    rig.hear_merge(n).await;
    assert_eq!(rig.schedule(one).await.marks, 1);
    assert_eq!(rig.schedule(two).await.marks, 1);
}

#[tokio::test]
async fn a_deadlock_is_not_possible_with_apply_pr() {
    let rig = Rig::new().await;
    let at = Some(Utc::now() - secs(60));
    let merged: Vec<i32> = (0..20)
        .map(|i| rig.squash_on_host(&format!("b{i}"), at).0)
        .collect();
    let mut releases = vec![rig.release(&rig.git.head()).await];
    for i in 1..20 {
        releases.push(rig.release(&rig.git.commit(&format!("c{i}"))).await);
    }
    for r in &releases {
        rig.make_due(*r).await;
    }
    let (w, _) = worker(&rig);
    let merges = futures_util::future::join_all(merged.iter().map(|&n| rig.hear_merge(n)));
    let ticks = async {
        for i in 0..20 {
            w.tick(later(Duration::minutes(10 * i))).await;
        }
    };
    tokio::join!(merges, ticks);
    while w.tick(later(Duration::days(1))).await {}
    for r in releases {
        assert_eq!(rig.contents(r).await, Some(ready(&merged)));
    }
}

/// A queued description that cannot be taken off the queue, for good.
#[tokio::test]
async fn a_lasting_error_on_the_revert_queue_does_not_stop_the_releases() {
    let (_db, rig) = Rig::private().await;
    let (n, release) = released(&rig).await;
    rig.make_due(release).await;
    for sql in [
        "INSERT INTO dbt.revert_reads (change_request_id) SELECT id FROM dbt.change_requests",
        "CREATE FUNCTION refuse_read() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE 'no'; END $$",
        "CREATE TRIGGER refuse_read BEFORE DELETE ON dbt.revert_reads \
         FOR EACH ROW EXECUTE FUNCTION refuse_read()",
    ] {
        sqlx::query(sql).execute(&rig.fx.db.pool).await.unwrap();
    }
    let (w, reader) = worker(&rig);
    assert!(w.tick(later(secs(1))).await);
    assert_eq!(reader.calls(), 1);
    assert_eq!(rig.contents(release).await, Some(ready(&[n])));
    // With nothing left to read it rests, rather than turning on the broken queue.
    assert!(!w.tick(later(secs(2))).await);
}
