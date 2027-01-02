"""Egret's cluster policy, applied to every task when its Dag file is parsed."""
from airflow.exceptions import AirflowClusterPolicyViolation

from egret_airflow import guard


def task_policy(task):
    if task.executor_config:
        raise AirflowClusterPolicyViolation(
            f"Egret does not run tasks with executor_config (Dag {task.dag_id!r}, task "
            f"{task.task_id!r}): remove it. The instance decides how its task pods are built."
        )
    guard.on_task(task)
