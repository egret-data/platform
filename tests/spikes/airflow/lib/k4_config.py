#!/usr/bin/env python3
"""The fake Egret's identity.json for a K-4 run.  k4_config.py <cluster issuer>"""
from __future__ import annotations

import json
import secrets
import sys

WORKSPACE = "6f1d3c9a-2b4e-4d8a-9c1f-7a2b3c4d5e6f"  # manifests/25-config.yaml


def config(issuer: str, engine_lifetime: int = 120) -> dict:
    instances, connections = {}, {}
    for letter, environment in (("a", "shop-prod"), ("b", "shop-staging")):
        instances[f"af-{letter}"] = {
            "environment": environment,
            "api_url": f"http://airflow-api-server.af-{letter}.svc:8080",
            "audience": f"egret-airflow-{letter}",
            "issuer": f"https://egret.example/{letter}",
            "workspace": WORKSPACE,
        }
        connections[environment] = {
            "egret_engine": {"conn_type": "trino", "host": "trino.invalid", "port": 8443},
            # A password that is not a JWT, so that only the secrets masker can hide it. A
            # canary for this run, not a credential: it opens nothing.
            "egret_static": {"conn_type": "generic", "host": "static.invalid", "port": 1,
                             "password": secrets.token_hex(24)}}
    return {
        "jwks_file": "/etc/egret/identity/jwks.json",
        "issuer": issuer,
        "audience": "egret-broker",
        "engine_key_file": "/etc/egret/keys/engine.pem",
        "engine_lifetime": engine_lifetime,
        "airflow_key_file": "/etc/egret/keys/airflow.pem",
        "instances": instances,
        "connections": connections,
    }


if __name__ == "__main__":
    print(json.dumps(config(sys.argv[1]), indent=2))
