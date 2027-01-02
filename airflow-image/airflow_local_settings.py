"""Loaded by every Airflow process at start. An error here stops the process."""
from egret_airflow import config, executor_config, policy

config.check()
executor_config.install()


def task_policy(task):
    policy.task_policy(task)


__all__ = ["task_policy"]
