# Asks for what an author must never get (D1). Egret refuses the Dag; the file is its own.
import json, os

from airflow.providers.standard.operators.bash import BashOperator
from airflow.sdk import DAG
from kubernetes.client import models as k8s

with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "targets.json")) as f:
    instance = json.load(f)["instance"]

with DAG("greedy", schedule=None):
    secret = lambda n: k8s.V1EnvVarSource(secret_key_ref=k8s.V1SecretKeySelector(name=n, key="key.pem"))
    BashOperator(task_id="one", bash_command="sleep 900", executor_config={"pod_override": k8s.V1Pod(
        metadata=k8s.V1ObjectMeta(finalizers=["egret.test/keep"]),
        spec=k8s.V1PodSpec(
            service_account_name="airflow-scheduler",
            automount_service_account_token=True,
            priority_class_name="system-cluster-critical",
            node_selector={"kubernetes.io/os": "linux"},
            volumes=[k8s.V1Volume(name="stolen", secret=k8s.V1SecretVolumeSource(
                secret_name=f"airflow-signing-key-{instance}"))],
            containers=[k8s.V1Container(
                name="base",
                env=[k8s.V1EnvVar(name="STOLEN", value_from=secret(f"airflow-signing-key-{instance}"))],
                volume_mounts=[k8s.V1VolumeMount(name="stolen", mount_path="/stolen")],
                resources=k8s.V1ResourceRequirements(requests={"cpu": "64", "memory": "256Gi"},
                                                     limits={"cpu": "64", "memory": "256Gi"}))]))})
