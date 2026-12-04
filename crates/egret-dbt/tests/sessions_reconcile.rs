//! `reconcile` is global (it fails every live session whose pod cannot be adopted), so it runs in
//! its own test binary: it must not overlap other tests' live sessions.

mod common;
use common::rig::*;

#[tokio::test]
async fn reconcile_fails_sessions_whose_pod_cannot_be_adopted() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let n = r.fx.studio.clone().unwrap().reconcile().await.unwrap();
    assert!(n >= 1);
    let (_, v) = r.get(&r.dev).await;
    assert_eq!(v["state"], "failed");
    assert!(v["error"].as_str().unwrap().contains("restarted"));
}
