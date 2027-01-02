//! The Rust half of `deploy/helm/test-airflow-probe-kind.sh`: one check against the cluster of
//! `KUBECONFIG`, as Egret's account. Does nothing without the script's variables.

use egret_airflow::manifests::InstanceSpec;
use egret_airflow::probe::{Lease, Prober, Target};
use egret_airflow::AirflowCheckState;
use egret_provisioner::kube_client::LiveKube;
use uuid::Uuid;

struct Held;

#[async_trait::async_trait]
impl Lease for Held {
    async fn renew(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn one_check() {
    let Ok(check) = std::env::var("EGRET_AIRFLOW_PROBE_CHECK") else {
        return;
    };
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let spec = InstanceSpec {
        id: var("EGRET_AIRFLOW_PROBE_INSTANCE").parse().expect("uuid"),
        workspace: Uuid::new_v4(),
        namespace: "af-a".into(),
        image: var("EGRET_AIRFLOW_PROBE_IMAGE"),
        max_task_pods: 4,
        default_priority_class: String::new(),
        production: false,
        default_priority_class: String::new(),
        wait_for: ("egret.egret.svc".into(), 8080),
    };
    let kube = LiveKube::from_kubeconfig().await.expect("cluster");
    let prober = Prober::new(&kube, &Held, &spec, "egret-airflow-probe");
    let target = |host: &str, port: u16, required: bool| Target {
        host: host.into(),
        port,
        required,
    };
    let outcome = match check.as_str() {
        "namespace" => prober.namespace(&[]).await,
        "network" => {
            prober
                .network(&[
                    target("egret.egret.svc", 8080, true),
                    target("169.254.169.254", 80, false),
                ])
                .await
        }
        "api-access" => prober.api_access().await,
        "task-pods" => prober.task_pods().await,
        other => panic!("no check {other}"),
    }
    .expect("lease");
    let expected = match var("EGRET_AIRFLOW_PROBE_EXPECT").as_str() {
        "passed" => AirflowCheckState::Passed,
        "open" => AirflowCheckState::Failed,
        _ => AirflowCheckState::NotChecked,
    };
    assert_eq!(outcome.state, expected, "{check}");
}
