//! The real session server (`dbt-image/`) behind the real routes: egret starts it through the
//! subprocess launcher and drives files and git over HTTP against a real git repository.
//! Needs `python3` and `git`; skipped (loudly) without them.

mod common;
use axum::http::StatusCode;
use common::rig::Prov;
use common::{engine, Fixture, Studio};
use egret_dbt::SubprocessDbtLauncher;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn have(bin: &str) -> bool {
    Command::new(bin).arg("--version").output().is_ok()
}

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@x")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@x")
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

#[tokio::test]
async fn files_and_git_through_the_real_session_server() {
    if !have("python3") || !have("git") {
        eprintln!("python3 or git missing; skipped");
        return;
    }
    let image = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../dbt-image");
    let image = image.canonicalize().expect("dbt-image/");
    let tmp = std::env::temp_dir().join(format!("egret-dbt-e2e-{}", uuid::Uuid::new_v4().simple()));
    let data = tmp.join("data");
    std::fs::create_dir_all(&data).unwrap();

    // origin: a bare repo with a dbt-ish project at its root.
    let seed = tmp.join("seed");
    std::fs::create_dir_all(seed.join("models")).unwrap();
    std::fs::write(seed.join("dbt_project.yml"), "name: shop\n").unwrap();
    std::fs::write(seed.join("models/a.sql"), "select 1\n").unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-qm", "init"]);
    let origin = tmp.join("origin.git");
    git(
        &tmp,
        &[
            "clone",
            "-q",
            "--bare",
            seed.to_str().unwrap(),
            origin.to_str().unwrap(),
        ],
    );

    let launcher = Arc::new(SubprocessDbtLauncher::new(
        vec![
            "env".into(),
            format!("PYTHONPATH={}", image.display()),
            format!(
                "EGRET_DBT_OVERRIDES={}",
                image.join("packages/egret_overrides").display()
            ),
            // The test remote is a local path; production allows https and ssh only.
            "EGRET_DBT_GIT_PROTOCOLS=file:https:ssh".into(),
            "python3".into(),
            "-m".into(),
            "egret_dbt_server".into(),
        ],
        data.clone(),
        Duration::from_secs(30),
    ));
    let fx = Fixture::with_studio(Some(Studio {
        launcher: launcher.clone(),
        provisioner: Arc::new(Prov {
            fail: false,
            panics: Default::default(),
            seen: Mutex::new(vec![]),
            revoked: Mutex::new(vec![]),
            revoke_fails: Default::default(),
            removed: Mutex::new(vec![]),
        }),
        idle: Duration::from_secs(3600),
    }))
    .await;
    fx.set_feature(true).await;
    let admin = fx.member("dbt_secret_manager").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name":"Shop","repo_url":"https://git.example.test:1/acme/shop.git",
                    "engine_database_id":eng,"dev_catalog":"dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let dev = fx.member("ws_editor").await;
    let sess = format!("/projects/{pid}/session");

    // The project's URL is https://git.example.test (not reachable), and egret clones the working
    // copy as soon as the session is `ready` (#1172), racing anything the test does after it sees
    // `ready`. So the real working copy goes in place before Start: the volume is
    // `<workspace>-<project>-<user>` under the launcher's data dir, and `/init` keeps a `.git`
    // that is already there instead of cloning.
    let vol = data.join(format!(
        "{}-{}-{}",
        fx.ws.0.simple(),
        uuid::Uuid::parse_str(&pid).unwrap().simple(),
        dev.id.simple()
    ));
    std::fs::create_dir_all(&vol).unwrap();
    git(&vol, &["clone", "-q", origin.to_str().unwrap(), "repo"]);
    git(
        &vol.join("repo"),
        &["config", "--local", "user.useConfigOnly", "false"],
    );

    let (s, _) = fx.send("POST", &sess, Some(&dev), true).await;
    assert_eq!(s, StatusCode::OK);
    let ready_budget = Duration::from_secs(60);
    let awaited = std::time::Instant::now();
    loop {
        let (s, v) = fx.send("GET", &sess, Some(&dev), false).await;
        assert_eq!(
            s,
            StatusCode::OK,
            "GET session while waiting for ready: {v}"
        );
        if v["state"] == "ready" {
            break;
        }
        assert_ne!(
            v["state"],
            "failed",
            "session failed while coming up: error={}; body={v}",
            v["error"]
        );
        assert!(
            awaited.elapsed() < ready_budget,
            "step 'wait for dbt session ready': state={} after {ready_budget:?}; body={v}",
            v["state"]
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let call = |m: &'static str, rest: String, body: Value| {
        let (fx, dev, sess) = (&fx, &dev, &sess);
        async move {
            fx.send_json(
                m,
                &format!("{sess}{rest}"),
                Some(dev),
                m != "GET",
                &body.to_string(),
            )
            .await
        }
    };

    let (s, t) = call("GET", "/files?recursive=true".into(), Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let names: Vec<&str> = t["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"models/a.sql"), "{names:?}");
    let (_, sv) = fx.send("GET", &sess, Some(&dev), false).await;
    assert_eq!(sv["branch"], "main");
    assert_eq!(sv["git"]["protected_branch"], true);

    // edit, optimistic concurrency, and the protected branch
    let (_, f) = call("GET", "/file?path=models/a.sql".into(), Value::Null).await;
    assert_eq!(f["content"], "select 1\n");
    let (s, _) = call(
        "PUT",
        "/file?path=models/a.sql".into(),
        json!({"content":"select 2\n","base_sha256":f["sha256"]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = call(
        "PUT",
        "/file?path=models/a.sql".into(),
        json!({"content":"select 3\n","base_sha256":f["sha256"]}),
    )
    .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("file_changed"))
    );
    let (s, b) = call("POST", "/git/commit".into(), json!({"message":"x"})).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("protected_branch"))
    );
    let (s, b) = call("GET", "/file?path=../../etc/passwd".into(), Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");

    // branch, commit, diff
    let (s, b) = call("POST", "/git/branch".into(), json!({"name":"feat/x"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, d) = call("GET", "/git/diff?path=models/a.sql".into(), Value::Null).await;
    assert_eq!(
        (d["old_text"].as_str(), d["new_text"].as_str()),
        (Some("select 1\n"), Some("select 2\n"))
    );
    let (s, c) = call("POST", "/git/commit".into(), json!({"message":"change a"})).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert!(c["sha"].as_str().unwrap().len() >= 7);
    assert_eq!(c["status"]["branch"], "feat/x");
    assert_eq!(c["status"]["changes"], json!([]));

    let _ = std::fs::remove_dir_all(&tmp);
    drop(launcher);
}
