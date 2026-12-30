"""Three tasks: the probe checks the worker pod's boundary; two chain to show tasks still run."""

from airflow.sdk import dag, task


@dag(dag_id="k2_two_tasks", schedule=None, catchup=False)
def k2_two_tasks():
    @task
    def probe() -> dict:
        import json
        import pathlib
        import socket
        import urllib.error
        import urllib.request

        result = {
            "keys_dir": pathlib.Path("/etc/airflow/keys").exists(),
            "egret_jwks": pathlib.Path("/etc/airflow/egret-jwks").exists(),
            "instance_jwks": pathlib.Path("/etc/airflow/instance-jwks").exists(),
            "workload_token_rest_code": None,
        }
        token = ""
        try:
            args = [a.decode() for a in pathlib.Path("/proc/1/cmdline").read_bytes().split(b"\0")]
            if "--json-string" in args:
                workload = json.loads(args[args.index("--json-string") + 1])
                token = workload.get("token") or ""
        except Exception:
            token = ""
        if token:
            request = urllib.request.Request(
                "http://airflow-api-server.af-a.svc:8080/api/v2/dags"
            )
            request.add_header("Authorization", "Bearer " + token)
            try:
                with urllib.request.urlopen(request, timeout=10) as response:
                    result["workload_token_rest_code"] = response.status
            except urllib.error.HTTPError as exc:
                result["workload_token_rest_code"] = exc.code
            except Exception as exc:  # noqa: BLE001
                result["workload_token_rest_code"] = type(exc).__name__
        result["workload_token_present"] = bool(token)
        try:
            socket.create_connection(("postgres.af-db.svc", 5432), timeout=5).close()
            result["postgres_reachable"] = True
        except OSError:
            result["postgres_reachable"] = False
        if result["keys_dir"]:
            raise AssertionError("the instance private key is mounted in the worker pod")
        if result["egret_jwks"] or result["instance_jwks"]:
            raise AssertionError("a JWKS is mounted in the worker pod")
        if result["workload_token_rest_code"] != 403:
            raise AssertionError(
                f"the workload token on REST gave {result['workload_token_rest_code']!r}, want 403"
            )
        if result["postgres_reachable"]:
            raise AssertionError("the metadata database is reachable from a task pod")
        return result

    @task
    def first() -> str:
        return "ok"

    @task
    def second(value: str) -> str:
        return value + "-2"

    probe()
    second(first())


k2_two_tasks()
