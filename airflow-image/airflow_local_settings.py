"""Loaded by every Airflow process at start. An error here stops the process."""
from egret_airflow import config, executor_config, log_credential, policy

config.check()
executor_config.install()
log_credential.install()


def task_policy(task):
    policy.task_policy(task)


__all__ = ["task_policy"]
