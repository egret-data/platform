"""An egret_engine connection as Airflow reads it from AIRFLOW_CONN_..., with a token of the
broker's own code.  trino_conn.py <spike root> <engine key> <lifetime>"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(sys.argv[1]) / "broker"))
import identity  # noqa: E402

gate = identity.Gate(jwks={"keys": []}, issuer="", audience="", running=None, audit=None,
                     namespaces={"ns": "shop-prod"}, engine_key=Path(sys.argv[2]).read_text(),
                     engine_lifetime=int(sys.argv[3]))
grant = gate.engine_token("ns", identity.WORKER, "shop-prod")
print(json.dumps({"conn_type": "trino", "host": "trino.egret-engine.svc", "port": 8443, "login": grant["user"],
                  "password": grant["token"], "extra": {"jwt__token": grant["token"]}}))
