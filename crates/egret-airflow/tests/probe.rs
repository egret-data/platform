//! The verdicts of the probes (design section 6): passed, open and not checked. The probes
//! themselves run on a real cluster, see `deploy/helm/test-airflow-probe-kind.sh`.

use std::time::Duration;

use egret_airflow::manifests::InstanceSpec;
use egret_airflow::probe::{
    api_access_verdict, network_verdict, task_pods_verdict, Lease, LeaseLost, Prober,
};
use egret_airflow::AirflowCheckState::{Failed, NotChecked, Passed};
use egret_provisioner::kube_client::{FakeKube, KubeClient};
use serde_json::{json, Value};
use uuid::Uuid;

struct Held(bool);

#[async_trait::async_trait]
impl Lease for Held {
    async fn renew(&self) -> bool {
        self.0
    }
}

fn spec() -> InstanceSpec {
    InstanceSpec {
        id: Uuid::new_v4(),
        workspace: Uuid::new_v4(),
        namespace: "af-a".into(),
        image: "egret-airflow:1".into(),
        max_task_pods: 4,
        production: false,
        default_priority_class: String::new(),
        wait_for: ("egret.egret.svc".into(), 8080),
        default_priority_class: String::new(),
    }
}

fn object(kind: &str, name: &str, labels: Value) -> Value {
    json!({ "apiVersion": "v1", "kind": kind,
            "metadata": { "name": name, "namespace": "af-a", "labels": labels } })
}

#[test]
fn a_network_wall_passes_only_with_its_control() {
    let required = [true, false];
    // reached from the instance: open, with or without a control
    assert_eq!(network_verdict(true, &required, "11", "10"), Failed);
    assert_eq!(network_verdict(false, &required, "00", "10"), Failed);
    // the prober reached nothing it may reach
    assert_eq!(network_verdict(false, &required, "11", "00"), NotChecked);
    // a required target without a control; another one is skipped
    assert_eq!(network_verdict(true, &required, "01", "00"), NotChecked);
    assert_eq!(network_verdict(true, &required, "10", "00"), Passed);
    // an answer that does not cover every target proves nothing
    assert_eq!(network_verdict(true, &required, "1", "0"), NotChecked);
}

#[test]
fn the_api_wall_needs_both_sides() {
    assert_eq!(api_access_verdict(true, true, false), Passed);
    assert_eq!(api_access_verdict(true, true, true), Failed);
    assert_eq!(api_access_verdict(false, true, false), NotChecked);
    assert_eq!(api_access_verdict(true, false, false), NotChecked);
}

#[test]
fn the_task_pod_wall_needs_the_template_accepted() {
    assert_eq!(task_pods_verdict("a", "rrr", "rrr"), Passed);
    assert_eq!(task_pods_verdict("a", "rar", "rrr"), Failed);
    assert_eq!(task_pods_verdict("a", "rrr", "rra"), Failed);
    assert_eq!(task_pods_verdict("r", "rrr", "rrr"), NotChecked);
    assert_eq!(task_pods_verdict("a", "r?r", "rrr"), NotChecked);
    assert_eq!(task_pods_verdict("a", "rrr", ""), NotChecked);
}

async fn add(kube: &FakeKube, o: Value) {
    kube.apply(&o).await.expect("apply");
}

fn namespace(kube: &FakeKube, enforce: &str) {
    kube.set_live(
        json!({ "apiVersion": "v1", "kind": "Namespace", "metadata": {
        "name": "af-a", "labels": { "pod-security.kubernetes.io/enforce": enforce } } }),
    );
}

async fn check_namespace(kube: &FakeKube) -> egret_airflow::AirflowCheckState {
    let spec = spec();
    let lease = Held(true);
    let prober = Prober::new(kube, &lease, &spec, "probes");
    prober.namespace(&[]).await.expect("lease").state
}

#[tokio::test]
async fn the_namespace_holds_no_foreign_object() {
    let kube = FakeKube::default();
    assert_eq!(
        check_namespace(&kube).await,
        NotChecked,
        "no namespace read"
    );
    namespace(&kube, "restricted");
    add(&kube, object("ConfigMap", "kube-root-ca.crt", json!({}))).await;
    add(&kube, object("ServiceAccount", "default", json!({}))).await;
    assert_eq!(check_namespace(&kube).await, Passed);
    for kind in [
        "Secret",
        "ConfigMap",
        "ServiceAccount",
        "RoleBinding",
        "NetworkPolicy",
        "Job",
    ] {
        let kube = FakeKube::default();
        namespace(&kube, "restricted");
        add(&kube, object(kind, "somebody-elses", json!({}))).await;
        assert_eq!(check_namespace(&kube).await, Failed, "{kind}");
    }
    let kube = FakeKube::default();
    namespace(&kube, "baseline");
    assert_eq!(check_namespace(&kube).await, Failed);
}

#[tokio::test]
async fn a_probe_that_never_answers_is_not_checked_and_leftovers_go() {
    let kube = FakeKube::default();
    let spec = spec();
    let left = json!({ "egret/instance": spec.id.to_string(), "egret/probe": "network" });
    add(&kube, object("Job", "egret-probe-old", left)).await;
    let lease = Held(true);
    let mut prober = Prober::new(&kube, &lease, &spec, "probes");
    prober.patience = Duration::ZERO;
    assert_eq!(prober.network(&[]).await.expect("lease").state, NotChecked);
    assert_eq!(prober.api_access().await.expect("lease").state, NotChecked);
    assert_eq!(prober.task_pods().await.expect("lease").state, NotChecked);
    assert!(kube
        .deleted
        .lock()
        .unwrap()
        .contains(&"Job/egret-probe-old".to_string()));
}

#[tokio::test]
async fn a_lost_lease_stops_before_the_cluster_is_written() {
    let kube = FakeKube::default();
    let spec = spec();
    let lease = Held(false);
    let prober = Prober::new(&kube, &lease, &spec, "probes");
    assert!(matches!(prober.network(&[]).await, Err(LeaseLost)));
    assert!(kube.applied.lock().unwrap().is_empty());
}
