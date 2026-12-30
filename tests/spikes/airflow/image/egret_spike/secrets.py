"""K-4: connections of a task, from Egret's broker.

Set as `[workers] secrets_backend` in the worker pod only. A connection is asked for by name
with the pod's own token and the environment of this instance; the password is a short-lived
engine token. The token file is read for every request, because the kubelet renews it.

A refusal is final (no other backend is asked). A name Egret does not know is left to
Airflow's other backends.
"""
from __future__ import annotations

import json
import logging
import urllib.error
import urllib.request
from pathlib import Path

from airflow.sdk.bases.secrets_backend import BaseSecretsBackend
from airflow.sdk.exceptions import AirflowSecretsBackendAccessDenied

log = logging.getLogger(__name__)


class EgretSecretsBackend(BaseSecretsBackend):
    def __init__(self, *, broker_url: str, environment: str, token_file: str, **kwargs):
        super().__init__(**kwargs)
        self.broker_url = broker_url.rstrip("/")
        self.environment = environment
        self.token_file = token_file

    def get_connection(self, conn_id: str, team_name: str | None = None):
        from airflow.sdk import Connection

        try:
            token = Path(self.token_file).read_text().strip()
            request = urllib.request.Request(
                self.broker_url + "/broker/connection",
                data=json.dumps({"environment": self.environment, "name": conn_id}).encode(),
                headers={"Authorization": f"Bearer {token}"})
            with urllib.request.urlopen(request, timeout=15) as response:
                answer = json.load(response)
        except urllib.error.HTTPError as exc:
            if exc.code == 404:
                return None
            log.warning("Egret refused connection %s: HTTP %s", conn_id, exc.code)
            if exc.code in (401, 403):
                raise AirflowSecretsBackendAccessDenied(
                    f"Egret refused connection {conn_id}: HTTP {exc.code}") from None
            raise
        except OSError:
            log.warning("cannot ask Egret for connection %s", conn_id, exc_info=True)
            raise
        return Connection(
            conn_id=conn_id, conn_type=answer["conn_type"], host=answer["host"],
            port=answer["port"], login=answer["login"], password=answer["password"],
            schema=answer.get("schema"), extra=answer.get("extra"))
