"""The dbt profile, generated per invocation from what egret sends (never authored by users).

The JWT travels in the environment (`DBT_ENV_SECRET_EGRET_ENGINE_TOKEN`), not in the file. The profile lives in a
private directory outside the repository and is removed when the run ends. Every value that lands
in the file is restricted to a plain-identifier alphabet: profiles are Jinja-rendered, so a `{{`
in a hostname must not be able to execute anything.
"""
import json
import os
import re
import shutil
import tempfile

from .errors import ApiError

_IDENT = re.compile(r"^[A-Za-z0-9_.\-]{1,255}$")
_HOST = re.compile(r"^[A-Za-z0-9_.\-:\[\]]{1,255}$")
PROFILE_NAME = "egret"
TARGET = "dev"


def _bad(msg):
    return ApiError(400, "invalid_input", msg)


def parse_engine(engine, need_token=True):
    """Validate the `engine` object of a request; returns a clean dict.

    A job pod passes `need_token=False`: dbt reaches the engine through the pod's engine proxy,
    which holds the token, so a request that carries one is refused rather than ignored."""
    if not isinstance(engine, dict):
        raise _bad("engine is required")
    out = {}
    adapter = engine.get("adapter", "trino")
    if adapter not in ("trino", "starrocks"):
        raise _bad("engine.adapter must be trino or starrocks")
    out["adapter"] = adapter
    if adapter == "starrocks":
        # The MySQL driver reads the JWT itself (decision D1): it is required, and there is no
        # HTTP scheme. Nothing here ever lands in the profile, only in a private file.
        need_token = True
    for key, rx in (("host", _HOST), ("user", _IDENT), ("catalog", _IDENT), ("schema", _IDENT)):
        v = engine.get(key)
        if not isinstance(v, str) or not rx.fullmatch(v):
            raise _bad(f"engine.{key} is missing or invalid")
        out[key] = v
    port = engine.get("port")
    if isinstance(port, bool) or not isinstance(port, int) or not 1 <= port <= 65535:
        raise _bad("engine.port is missing or invalid")
    out["port"] = port
    scheme = engine.get("http_scheme", "https")
    if adapter == "starrocks":
        scheme = "https"  # TLS to the FE is not optional
    if scheme not in ("http", "https"):
        raise _bad("engine.http_scheme must be http or https")
    out["http_scheme"] = scheme
    token = engine.get("token")
    if not need_token:
        if token is not None:
            raise _bad("engine.token must not be sent to dbt")
        token = None
    elif not isinstance(token, str) or not token or len(token) > 16384 or "\n" in token:
        raise _bad("engine.token is missing or invalid")
    out["token"] = token
    ca = engine.get("tls_cert")
    if ca is not None and (not isinstance(ca, str) or len(ca) > 65536):
        raise _bad("engine.tls_cert is invalid")
    out["tls_cert"] = ca
    out["verify"] = engine.get("verify", True) is not False
    return out


# dbt lets `env_var()` read a `DBT_ENV_SECRET_*` variable only inside profiles.yml / packages.yml
# (it refuses it in a model, macro or inline SQL) and scrubs it from its logs. A plain name would
# let the user's own SQL print the token (`{{ env_var('...') }}` ends up in compiled SQL and rows).
TOKEN_ENV = "DBT_ENV_SECRET_EGRET_ENGINE_TOKEN"


def redact(text, secret):
    return text.replace(secret, "***") if secret and isinstance(text, str) else text


def redact_deep(value, secret):
    """`value` with the secret replaced in every string inside lists, dicts and tuples."""
    if not secret:
        return value
    if isinstance(value, str):
        return value.replace(secret, "***")
    if isinstance(value, list):
        return [redact_deep(v, secret) for v in value]
    if isinstance(value, tuple):
        return tuple(redact_deep(v, secret) for v in value)
    if isinstance(value, dict):
        return {k: redact_deep(v, secret) for k, v in value.items()}
    return value


class ProfileDir:
    """`with ProfileDir(workspace, engine) as pd:` -> pd.path (the --profiles-dir), pd.env."""

    def __init__(self, workspace, engine, threads=4):
        self.engine = engine
        self.threads = threads
        root = os.path.join(workspace, ".egret-profiles")
        os.makedirs(root, mode=0o700, exist_ok=True)
        self.path = tempfile.mkdtemp(prefix="p-", dir=root)
        os.chmod(self.path, 0o700)
        e = engine
        if e.get("adapter") == "starrocks":
            self._starrocks(e)
            return
        cert = e["verify"]
        if e["tls_cert"] and e["http_scheme"] == "https":
            ca = os.path.join(self.path, "ca.pem")
            with open(ca, "w") as f:
                f.write(e["tls_cert"])
            cert = ca
        out = {
            "type": "trino",
            "method": "jwt" if e["token"] else "none",
            "user": e["user"],
            "host": e["host"],
            "port": e["port"],
            "http_scheme": e["http_scheme"],
            "database": e["catalog"],
            "schema": e["schema"],
            "threads": threads,
        }
        if e["token"]:
            out["jwt_token"] = "{{ env_var('" + TOKEN_ENV + "') }}"
        # Always explicit: left unset, dbt-trino prints "SSL certificate validation is disabled by
        # default" on every connect. Over http (a job pod's loopback proxy, which does the TLS and
        # the verification itself) the value is not used by the client.
        out["cert"] = cert if e["http_scheme"] == "https" else True
        doc = {PROFILE_NAME: {"target": TARGET, "outputs": {TARGET: out}}}
        # JSON is valid YAML: no hand-written quoting.
        with open(os.path.join(self.path, "profiles.yml"), "w") as f:
            json.dump(doc, f)
        # No token (a job pod: the proxy adds it): nothing secret reaches dbt's environment.
        self.env = {TOKEN_ENV: e["token"]} if e["token"] else {}

    def _starrocks(self, e):
        """dbt-starrocks 1.12.3 profile: the token is read from a 0600 file in this private
        directory (outside the checkout, so no artifact or git command sees it); the profile holds
        only its path. The directory is removed with the step."""
        token_path = os.path.join(self.path, "engine_token")
        fd = os.open(token_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(e["token"])
        out = {
            "type": "starrocks",
            "host": e["host"],
            "port": e["port"],
            "username": e["user"],
            "password": "",
            "catalog": e["catalog"],
            "schema": e["schema"],
            "threads": self.threads,
            "auth_plugin": "authentication_openid_connect_client",
            "openid_token_file": token_path,
            "ssl_verify_cert": bool(e["verify"]),
        }
        if e["tls_cert"]:
            ca = os.path.join(self.path, "ca.pem")
            with open(ca, "w") as f:
                f.write(e["tls_cert"])
            out["ssl_ca"] = ca
        doc = {PROFILE_NAME: {"target": TARGET, "outputs": {TARGET: out}}}
        with open(os.path.join(self.path, "profiles.yml"), "w") as f:
            json.dump(doc, f)
        self.env = {}

    def close(self):
        shutil.rmtree(self.path, ignore_errors=True)

    def __enter__(self):
        return self

    def __exit__(self, *a):
        self.close()
