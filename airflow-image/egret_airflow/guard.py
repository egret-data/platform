"""Stops dbt when a Cosmos task is cut short (execution_timeout, a stopped task).

Off unless EGRET_AIRFLOW_INTERRUPT_GUARD is "on". The class is wrapped, not each task:
Airflow runs a copy of the task, and a method bound to the original would start dbt where
on_kill() of the copy cannot find it."""
import os
import signal
import subprocess
import sys

from egret_airflow import config


def _stop(process, wait=20):
    if process is None or process.poll() is not None:
        return
    os.killpg(os.getpgid(process.pid), signal.SIGINT)
    try:
        process.communicate(timeout=wait)
    except subprocess.TimeoutExpired:
        os.killpg(os.getpgid(process.pid), signal.SIGKILL)
        process.wait()


def wrap(original):
    def run_subprocess(self, command, env, cwd, **kwargs):
        try:
            return original(self, command, env, cwd, **kwargs)
        except BaseException:
            _stop(getattr(self.subprocess_hook, "sub_process", None))
            # Airflow calls on_kill() next: signalling a reaped group would raise
            # ProcessLookupError in place of the task's own error.
            self.subprocess_hook.sub_process = None
            raise

    run_subprocess.egret_guard = True
    return run_subprocess


def on_task(task):
    cosmos = sys.modules.get("cosmos.operators.local")
    if not config.guard_on() or cosmos is None:
        return
    base = cosmos.AbstractDbtLocalBase
    operator = getattr(task, "operator_class", None) or type(task)
    if issubclass(operator, base) and not getattr(base.run_subprocess, "egret_guard", False):
        base.run_subprocess = wrap(base.run_subprocess)
