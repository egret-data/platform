//! A launcher whose pods survive an egret restart: reconcile adopts the pods it can still reach.
//! `reconcile` is global, so this case has its own test binary (see sessions_reconcile_gone.rs).
mod common;
use common::rig::*;

#[tokio::test]
async fn reconcile_adopts_a_pod_that_is_still_there() {
    let r = rig_with(
        FakeLauncher {
            survives: true,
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
    assert_eq!(studio.reconcile().await.unwrap(), 0);
    let (_, v) = r.get(&r.dev).await;
    assert_eq!(v["state"], "ready");
    assert!(r.launcher.stops.lock().unwrap().is_empty());
    // The runtime was rebuilt from what the launcher found, not kept from before.
    let rt = studio.runtime(id).expect("runtime restored");
    assert_eq!(rt.endpoint, "http://adopted.invalid:8080");
    assert_eq!(rt.bearer, "adopted-bearer");
}
