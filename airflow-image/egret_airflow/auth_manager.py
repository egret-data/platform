"""Airflow's auth manager for a managed instance: Egret's tokens and nothing else.

There is no login page, no user of Airflow's own and no token route. Only /api/v2 and the
Execution API (which checks the instance's own tokens) are served, and of the writes only
those ROLE_TABLE
allows. A new path or write is refused until it is listed there.
"""
import re
from dataclasses import dataclass

import jwt
from starlette.responses import JSONResponse

from airflow.api_fastapi.auth.managers.base_auth_manager import BaseAuthManager, BaseUser
from airflow.exceptions import AirflowException

from egret_airflow import config, executor_config, tokens

PUBLIC = frozenset({"/api/v2/monitor/health", "/api/v2/version"})
EXECUTION = "/execution"
API = "/api/v2/"
# Documentation and sign-in pages that Airflow serves inside the two APIs.
PAGES = re.compile(r"/execution/(docs|redoc|openapi\.json)(/.*)?|/api/v2/auth/.*")
_DAG = r"/api/v2/dags/[^/]+"
ALLOWED, REFUSED = True, False
_RUNS = _DAG + r"/dagRuns"
_RUN = _RUNS + r"/[^/]+"
_TASKS = r"/(taskInstances(/[^/]+(/-?\d+)?)?(/dry_run)?|taskGroupInstances/[^/]+(/dry_run)?)"
# What an "operate" token may write: (action, may it, methods, paths, read_extra it also needs).
# A write that no row allows is refused. A refused row waits for the Egret screen that uses it.
# A write whose answer carries task instances needs the claim that reading them needs.
ROLE_TABLE = (
    ("trigger", ALLOWED, ("POST",), _RUNS, None),
    ("clear a run", ALLOWED, ("POST",), _RUN + r"/clear", "rendered"),
    ("clear tasks", ALLOWED, ("POST",), _DAG + r"/clearTaskInstances", "rendered"),
    ("pause", ALLOWED, ("PATCH",), _DAG, None),
    ("mark state", REFUSED, ("PATCH",), _RUNS + rf"(/[^/]+({_TASKS})?)?", None),
    ("backfill", REFUSED, ("POST", "PUT"), r"/api/v2/backfills(/.*)?", None),
)
# What those writes ask the auth manager for, as (part of the Dag, method).
OPERATE = frozenset({(None, "PUT"), ("RUN", "POST"), ("RUN", "PUT"), ("TASK_INSTANCE", "PUT")})
# Parts of a Dag a read sees, and those it sees only with a claim. Anything else is refused.
READABLE = frozenset({None, "AUDIT_LOG", "DEPENDENCIES", "HITL_DETAIL", "RUN", "TASK", "VERSION", "WARNING"})
CLAIMED = {"XCOM": "xcom", "CODE": "source", "TASK_INSTANCE": "rendered", "TASK_LOGS": "logs"}


@dataclass(frozen=True)
class EgretUser(BaseUser):
    sub: str
    op: str
    read_extra: frozenset = frozenset()

    def get_id(self):
        return self.sub

    def get_name(self):
        return self.sub


def _user(claims):
    return EgretUser(claims["sub"], claims["op"], frozenset(claims.get("read_extra", [])))


def _verify(token):
    instance, workspace, keys = config.identity()
    return tokens.verify(token, keys, instance, workspace)


class Gate:
    """In front of the whole application, mounted parts included."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] == "lifespan":
            return await self.app(scope, receive, send)
        if scope["type"] != "http":
            return await send({"type": "websocket.close", "code": 1008})
        refusal = self._refusal(scope)
        if refusal:
            return await JSONResponse({"detail": refusal[1]}, status_code=refusal[0])(scope, receive, send)
        return await self.app(scope, receive, send)

    def _refusal(self, scope):
        path, root, method = scope["path"], scope.get("root_path", ""), scope["method"]
        if root and path.startswith(root):
            path = path[len(root):]
        reading = method in ("GET", "HEAD")
        if (path.startswith(EXECUTION + "/") and not PAGES.fullmatch(path)) or (reading and path in PUBLIC):
            return None
        headers = dict(scope["headers"])
        scheme, _, token = headers.get(b"authorization", b"").decode("latin-1").partition(" ")
        if scheme.lower() != "bearer" or not token:
            return 401, "Not authenticated"
        try:
            claims = _verify(token)
        except jwt.ExpiredSignatureError:
            return 401, "Token Expired"
        except jwt.InvalidTokenError:
            return 403, "Invalid JWT token"
        if not path.startswith(API) or PAGES.fullmatch(path):
            return 403, "Not served by this instance"
        if reading:
            return None
        for _, may, methods, pattern, claim in ROLE_TABLE:
            if may and method in methods and re.fullmatch(pattern, path):
                if claim and claim not in claims.get("read_extra", []):
                    return 403, f'This operation needs "{claim}" in read_extra'
                return None
        return 403, "Not an allowed operation"


def _name(value):
    return None if value is None else str(getattr(value, "value", value))


class EgretAuthManager(BaseAuthManager[EgretUser]):
    def init(self):
        config.identity()
        if not executor_config.installed():
            raise AirflowException("egret-airflow: airflow_local_settings of the image was not loaded")

    async def get_user_from_token(self, token):
        return _user(_verify(token))

    def deserialize_user(self, token):
        return _user(token)

    def serialize_user(self, user):
        return {"sub": user.sub, "op": user.op, "read_extra": sorted(user.read_extra)}

    def generate_jwt(self, user, *, expiration_time_in_seconds=0):
        from fastapi import HTTPException

        raise HTTPException(status_code=403, detail="This instance issues no tokens")

    generate_api_jwt = generate_jwt

    def revoke_token(self, token):
        return None

    def get_jwt_refresh_middleware(self):
        return []

    def get_fastapi_middlewares(self):
        return [(Gate, {})]

    def get_url_login(self, **kwargs):
        return ""

    @staticmethod
    def _reads(user, method):
        return isinstance(user, EgretUser) and _name(method) == "GET"

    def is_authorized_dag(self, *, method, user, access_entity=None, details=None):
        if not isinstance(user, EgretUser):
            return False
        part, method = _name(access_entity), _name(method)
        if method != "GET":
            return user.op == "operate" and (part, method) in OPERATE
        if part in CLAIMED:
            return CLAIMED[part] in user.read_extra
        return part in READABLE

    def is_authorized_asset(self, *, method, user, details=None):
        return self._reads(user, method)

    def is_authorized_asset_alias(self, *, method, user, details=None):
        return self._reads(user, method)

    def is_authorized_pool(self, *, method, user, details=None):
        return self._reads(user, method)

    def is_authorized_configuration(self, *, method, user, details=None):
        return False

    def is_authorized_connection(self, *, method, user, details=None):
        return False

    def is_authorized_variable(self, *, method, user, details=None):
        return False

    def is_authorized_team(self, *, method, user, details=None):
        return False

    def is_authorized_view(self, *, access_view, user, team_name=None):
        return isinstance(user, EgretUser)

    def is_authorized_custom_view(self, *, method, resource_name, user):
        return False

    def filter_authorized_menu_items(self, menu_items, *, user):
        return []
