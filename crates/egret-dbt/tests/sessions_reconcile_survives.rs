//! A launcher whose pods survive an egret restart: reconcile must leave their sessions alone.
mod common;
use common::rig::*;

#[tokio::test]
async fn reconcile_keeps_sessions_a_surviving_launcher_can_still_reach() {
    let r = rig_with(
        FakeLauncher {
            survives: true,
            ..Default::default()
        },
        false,
        "ranger",
    )
    .await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let n = r.fx.studio.clone().unwrap().reconcile().await.unwrap();
    assert_eq!(n, 0);
    let (_, v) = r.get(&r.dev).await;
    assert_eq!(v["state"], "ready");
    assert!(r.launcher.stops.lock().unwrap().is_empty());
}
