//! `reconcile` is global (it touches every live session), so each case has its own test binary.
mod common;
use common::rig::*;

#[tokio::test]
async fn reconcile_fails_a_session_whose_pod_is_gone_and_stops_it() {
    let r = rig_with(
        FakeLauncher {
            survives: true,
            adopt_fails: true,
            ..Default::default()
        },
        false,
        "ranger",
    )
    .await;
    let (_, started) = r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let id: uuid::Uuid = started["id"].as_str().unwrap().parse().unwrap();
    let studio = r.fx.studio.clone().unwrap();
    assert!(studio.reconcile().await.unwrap() >= 1);
    let (_, v) = r.get(&r.dev).await;
    assert_eq!(v["state"], "failed");
    assert_eq!(
        r.launcher.stops.lock().unwrap().len(),
        1,
        "pod and Secret cleaned up"
    );
    assert!(studio.runtime(id).is_none());
}
