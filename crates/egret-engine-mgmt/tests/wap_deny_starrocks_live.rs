//! Engine-gated (§17.3): on a real StarRocks FE running egret's `4.1.7-egret.4` image, a
//! write-audit-publish release schema `<schema>__r<n>` is denied to everyone but the run-as
//! account once the guard's policy has loaded. `#[ignore]`: it needs a FE that enforces the
//! policy `RangerCiGuard::protect` wrote, so it is run by hand with
//! `scripts/e2e/wap-deny-starrocks.sh` (see its header), never by CI.
//!
//! The schema lives in the Iceberg catalog the guard protects, not in `default_catalog`: the
//! deny is a Ranger policy on that catalog, so the test creates and reads `catalog.schema.t`, and
//! the guard's `protect` must have returned for that exact catalog and schema first.
//!
//! Env: `EGRET_TEST_STARROCKS_URL` (mysql://host:port of the FE), `EGRET_WAP_CATALOG` (the
//! external catalog the guard protected), `EGRET_WAP_DENY_SCHEMA` (the `__r<n>` schema the guard
//! protected; created here by root), `EGRET_WAP_RUN_AS` and `EGRET_WAP_OTHER` (two users, both
//! with password `pw`, that exist on the FE).

use mysql_async::prelude::Queryable;

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"))
}

async fn conn(url: &str, user: &str, pw: Option<&str>) -> mysql_async::Conn {
    let u = url::Url::parse(url).unwrap();
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname(u.host_str().unwrap())
        .tcp_port(u.port().unwrap_or(9030))
        .user(Some(user))
        .pass(pw)
        .prefer_socket(false);
    mysql_async::Conn::new(opts).await.expect("connect")
}

#[tokio::test]
#[ignore = "needs a StarRocks FE (egret fork) enforcing the guard's policy; see scripts/e2e/wap-deny-starrocks.sh"]
async fn a_release_schema_is_denied_to_everyone_but_the_run_as_account() {
    let url = env("EGRET_TEST_STARROCKS_URL");
    let schema = env("EGRET_WAP_DENY_SCHEMA");
    assert!(schema.contains("__r"), "{schema}");
    let catalog = env("EGRET_WAP_CATALOG");
    let (run_as, other) = (env("EGRET_WAP_RUN_AS"), env("EGRET_WAP_OTHER"));
    let fq = format!("`{catalog}`.`{schema}`");
    let mut root = conn(&url, "root", None).await;
    root.query_drop(format!("CREATE DATABASE IF NOT EXISTS {fq}"))
        .await
        .unwrap();
    root.query_drop(format!("CREATE TABLE IF NOT EXISTS {fq}.t (id INT)"))
        .await
        .unwrap();
    root.query_drop(format!("INSERT INTO {fq}.t VALUES (1)"))
        .await
        .unwrap();

    let mut denied = conn(&url, &other, Some("pw")).await;
    let r: Result<Vec<(i32,)>, _> = denied.query(format!("SELECT id FROM {fq}.t")).await;
    let mut allowed = conn(&url, &run_as, Some("pw")).await;
    let ok: Result<Vec<(i32,)>, _> = allowed.query(format!("SELECT id FROM {fq}.t")).await;
    let _ = root
        .query_drop(format!("DROP TABLE IF EXISTS {fq}.t FORCE"))
        .await;
    let _ = root
        .query_drop(format!("DROP DATABASE IF EXISTS {fq} FORCE"))
        .await;
    assert!(
        r.is_err(),
        "another user must be denied on {catalog}.{schema}, got {r:?}"
    );
    assert_eq!(
        ok.expect("the run-as account reads its own release schema"),
        vec![(1,)]
    );
}
