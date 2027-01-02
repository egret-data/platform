"""What every process of an instance needs. A missing or wrong value stops the process."""
import os
import uuid
from functools import cache

from airflow.configuration import conf

from egret_airflow import tokens

AUTH_MANAGER = "egret_airflow.auth_manager.EgretAuthManager"
INSTANCE_ID = "EGRET_AIRFLOW_INSTANCE_ID"
WORKSPACE_ID = "EGRET_AIRFLOW_WORKSPACE_ID"
PUBLIC_KEYS = "EGRET_AIRFLOW_PUBLIC_KEYS"
INTERRUPT_GUARD = "EGRET_AIRFLOW_INTERRUPT_GUARD"


def _uuid(name):
    value = os.environ.get(name, "")
    try:
        parsed = str(uuid.UUID(value))
    except ValueError:
        parsed = None
    if parsed != value:
        raise RuntimeError(f"egret-airflow: {name} must be a UUID")
    return value


def guard_on():
    value = os.environ.get(INTERRUPT_GUARD, "off")
    if value not in ("on", "off"):
        raise RuntimeError(f"egret-airflow: {INTERRUPT_GUARD} must be on or off")
    return value == "on"


@cache
def identity():
    """(instance id, workspace id, public keys by kid). Read once: a new key needs a restart."""
    path = os.environ.get(PUBLIC_KEYS, "")
    try:
        keys = tokens.load_keys(path)
    except Exception as error:
        raise RuntimeError(f"egret-airflow: {PUBLIC_KEYS} does not name a file of public keys: {error}") from error
    return _uuid(INSTANCE_ID), _uuid(WORKSPACE_ID), keys


def check():
    identity()
    guard_on()
    if conf.get("core", "auth_manager") != AUTH_MANAGER:
        raise RuntimeError(f"egret-airflow: core.auth_manager must be {AUTH_MANAGER}")
