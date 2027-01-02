//! The two Rust halves of `deploy/helm/test-airflow-instance-kind.sh`, which runs them: the
//! objects of one instance written out for `kubectl`, and its health through Egret's client.
//! Both do nothing without the script's variables.

use std::net::IpAddr;

use egret_airflow::manifests::{
    config_objects, migration_job, workload_objects, InstanceSpec, Material,
};
use egret_airflow::{ApiClient, InstanceKeys, InstanceService, SigningKey};
use serde_json::{json, Value};
use uuid::Uuid;

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

#[test]
fn write_objects() {
    let Ok(dir) = std::env::var("EGRET_AIRFLOW_KIND_DIR") else {
        return;
    };
    let read = |file: &str| std::fs::read_to_string(format!("{dir}/{file}")).expect(file);
    let spec = InstanceSpec {
        id: var("EGRET_AIRFLOW_KIND_INSTANCE").parse().expect("uuid"),
        workspace: Uuid::new_v4(),
        namespace: var("EGRET_AIRFLOW_KIND_NAMESPACE"),
        image: var("EGRET_AIRFLOW_KIND_IMAGE"),
        max_task_pods: 4,
        production: true,
        default_priority_class: String::new(),
        wait_for: ("egret.egret.svc".into(), 8080),
    };
    let keys = InstanceKeys {
        exec_signing: SigningKey {
            kid: Uuid::new_v4().to_string(),
            private_pem: read("signing.pem"),
        },
        fernet: read("fernet").trim().to_string(),
        api_secret: Uuid::new_v4().simple().to_string(),
    };
    let public_keys: Value = serde_json::from_str(&read("jwks.json")).expect("jwks");
    let material = Material {
        database_url: &var("EGRET_AIRFLOW_KIND_DATABASE_URL"),
        keys: &keys,
        public_keys: &public_keys,
    };
    for (file, items) in [
        (
            "config.json",
            config_objects(&spec, &material).expect("config"),
        ),
        ("job.json", vec![migration_job(&spec)]),
        ("workloads.json", workload_objects(&spec)),
    ] {
        let list = json!({ "apiVersion": "v1", "kind": "List", "items": items });
        std::fs::write(format!("{dir}/{file}"), list.to_string()).expect(file);
    }
}

#[tokio::test]
async fn health_through_egrets_client() {
    let Ok(address) = std::env::var("EGRET_AIRFLOW_KIND_ADDRESS") else {
        return;
    };
    let service = InstanceService::new(
        &var("EGRET_AIRFLOW_KIND_NAMESPACE"),
        &format!("airflow-api-server-{}", var("EGRET_AIRFLOW_KIND_INSTANCE")),
    )
    .expect("service");
    let address: IpAddr = address.parse().expect("address");
    let client = ApiClient::resolving(&service, address).expect("client");
    let health = client.health().await.expect("health");
    println!("{health:?}");
    println!("{:?}", client.version().await.expect("version"));
    for part in [
        health.metadatabase,
        health.scheduler,
        health.triggerer,
        health.dag_processor,
    ] {
        assert_eq!(part.map(|c| c.status).as_deref(), Some("healthy"));
    }
}
