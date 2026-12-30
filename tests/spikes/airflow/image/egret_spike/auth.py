"""Egret's Airflow auth manager for the K-2 spike (spec 5.1, decisions 1 to 7).

A REST token signed by Egret carries:
  sub        acting user id
  email      acting user email
  op         "read" or "operate" - the only operation class in the token
  workspace  the UUID of the Egret workspace this instance belongs to (must equal
             EGRET_AIRFLOW_WORKSPACE; fail closed when missing or not a UUID)
  jti        a unique id; not stored, so a token is not revocable and lives at most 120 s
  iat, nbf, exp, iss, aud   all required; exp - iat at most 120 s, iat at most 10 s ahead
  read_extra optional list, a subset of {"xcom", "rendered", "source"}: grants reads of
             XCom values, task instances (rendered fields are embedded in them) and DAG source

Two key sets (decision 1):
  * REST validates against EGRET_AIRFLOW_REST_JWKS, which holds only Egret's public keys
    and only their kids; this manager builds its own JWTValidator for it.
  * The Execution API trusts api_auth.trusted_jwks_url, which holds only the instance key's
    public JWK; an Egret key has no kid there and is refused. The instance private key is
    mounted only where Airflow signs with it (API server and scheduler).

The manager never issues tokens (decision 3): generate_jwt and generate_api_jwt raise 403,
the refresh middleware that would set a cookie is disabled, and the token-issuing paths are
refused for every operation class. Cookies are not a credential (decision 7).

The operate allowlist (decision 6) is a method and resource pair:
  allowed  PUT DAG (pause/unpause), POST and PUT RUN (trigger; clear/patch runs and notes;
           backfills create, dry run, pause, unpause, cancel), PUT TASK_INSTANCE (clear and
           mark tasks)
  refused  required-action (HITL) answers, pools, DAG delete, run delete, task delete, XCom writes, variables, connections,
           asset writes, configuration writes, everything else.

The read class allows GET only, without XCom values, task instances (rendered fields) and
DAG source unless the matching read_extra claim says so.
"""
from __future__ import annotations

import logging
import os
import re
import time
import uuid
from dataclasses import dataclass, field
from functools import cache
from typing import Any

from fastapi import HTTPException
from fastapi.responses import JSONResponse
from jwt import ExpiredSignatureError, InvalidTokenError
from starlette.middleware.base import BaseHTTPMiddleware
from starlette.requests import Request
from starlette.types import ASGIApp

from airflow.api_fastapi.auth.managers.base_auth_manager import (
    BaseAuthManager,
    BaseUser,
    ResourceMethod,
)
from airflow.api_fastapi.auth.managers.models.resource_details import DagAccessEntity
from airflow.api_fastapi.auth.tokens import JWKS, JWTValidator
from airflow.configuration import conf

log = logging.getLogger(__name__)

READ = "read"
OPERATE = "operate"
WORKSPACE_ENV = "EGRET_AIRFLOW_WORKSPACE"
REST_JWKS_ENV = "EGRET_AIRFLOW_REST_JWKS"

MAX_TOKEN_LIFETIME_SECONDS = 120
TOKEN_LEEWAY_SECONDS = 10
REQUIRED_CLAIMS = frozenset(
    {"sub", "email", "op", "workspace", "jti", "iat", "nbf", "exp", "iss", "aud"}
)
READ_EXTRA_CLAIMS = frozenset({"xcom", "rendered", "source"})

# Paths that answer without a token: health and version only. The Execution API has its own
# validator (the instance key), so its routes are left to it.
PUBLIC_PATHS = frozenset({"/api/v2/monitor/health", "/api/v2/version"})
EXECUTION_PREFIX = "/execution"
TOKEN_ISSUING_PATHS = frozenset(
    {"/auth/token", "/auth/token/cli", "/auth/token/login", "/ui/auth/token"}
)

# Dag sub-resources a read token sees without a claim. An entity not named here or below is
# refused, so a new one in a later Airflow fails closed.
# Writes that ask Airflow for the same permission as an allowed one (PUT on a task instance
# or a Dag), so the auth manager cannot tell them apart. Refused by path for every token.
UNCLAIMED_WRITE_PATHS = re.compile(
    r"^/api/v2/parseDagFile/|/taskInstances/[^/]+(?:/-?\d+)?/state-store(?:/|$)"
)
READABLE_DAG_ENTITIES = frozenset(
    {None, "AUDIT_LOG", "DEPENDENCIES", "HITL_DETAIL", "RUN", "TASK", "TASK_LOGS",
     "VERSION", "WARNING"}
)
CLAIMED_DAG_ENTITIES = {"XCOM": "xcom", "CODE": "source", "TASK_INSTANCE": "rendered"}

# Operate writes allowed on a Dag: (access entity or None, method).
OPERATE_DAG_WRITES = frozenset(
    {
        (None, "PUT"),  # pause/unpause the Dag
        ("RUN", "POST"),  # trigger; backfill create and dry run
        ("RUN", "PUT"),  # clear/patch runs and notes; backfill pause/unpause/cancel
        ("TASK_INSTANCE", "PUT"),  # clear and mark task instances
    }
)


def _method_name(method: Any) -> str:
    return str(getattr(method, "value", method))


def _entity_name(entity: Any) -> str | None:
    if entity is None:
        return None
    return str(getattr(entity, "value", entity))


@dataclass(frozen=True)
class EgretUser(BaseUser):
    sub: str
    email: str
    op: str
    read_extra: frozenset[str] = field(default_factory=frozenset)

    def get_id(self) -> str:
        return self.sub

    def get_name(self) -> str:
        return self.email

    def allows(self, extra: str) -> bool:
        return extra in self.read_extra


def _is_egret_user(user: Any) -> bool:
    return isinstance(user, EgretUser) and user.op in (READ, OPERATE)


class EgretAuthMiddleware(BaseHTTPMiddleware):
    """Require a valid Egret token everywhere except health, version and the Execution API.

    A cookie named `_token` is not a way to sign in (decision 7): only a Bearer header
    counts. The token-issuing paths are refused for every operation class (decision 3).
    """

    def __init__(self, app: ASGIApp) -> None:
        super().__init__(app)

    def _manager(self, request: Request) -> BaseAuthManager:
        manager = getattr(request.app.state, "auth_manager", None)
        if manager is not None:
            return manager
        from airflow.api_fastapi.app import get_auth_manager

        return get_auth_manager()

    async def dispatch(self, request: Request, call_next):
        path = request.scope.get("path", "") or "/"
        root = request.scope.get("root_path", "")
        if root and path.startswith(root):
            path = path[len(root) :] or "/"
        path = path.rstrip("/") or "/"
        if path in PUBLIC_PATHS or path == EXECUTION_PREFIX or path.startswith(EXECUTION_PREFIX + "/"):
            return await call_next(request)

        authorization = request.headers.get("authorization", "")
        scheme, _, credentials = authorization.partition(" ")
        token = credentials.strip() if scheme.lower() == "bearer" else ""
        if not token:
            return JSONResponse(status_code=401, content={"detail": "Not authenticated"})
        manager = self._manager(request)
        try:
            await manager.get_user_from_token(token)
        except ExpiredSignatureError:
            return JSONResponse(status_code=401, content={"detail": "Token Expired"})
        except InvalidTokenError:
            return JSONResponse(status_code=403, content={"detail": "Invalid JWT token"})
        if path in TOKEN_ISSUING_PATHS:
            return JSONResponse(
                status_code=403,
                content={"detail": "Egret's auth manager does not issue Airflow tokens"},
            )
        if request.method not in ("GET", "HEAD", "OPTIONS") and UNCLAIMED_WRITE_PATHS.search(path):
            return JSONResponse(status_code=403, content={"detail": "Not an allowed operation"})
        return await call_next(request)


class EgretAuthManager(BaseAuthManager[EgretUser]):
    """Turns Egret-signed REST tokens into an EgretUser and applies the operation allowlist."""

    def __init__(self) -> None:
        super().__init__()
        workspace = os.environ.get(WORKSPACE_ENV, "").strip()
        if not workspace:
            raise RuntimeError(f"{WORKSPACE_ENV} is not configured; refusing to start")
        try:
            workspace_uuid = uuid.UUID(workspace)
        except ValueError as exc:
            raise RuntimeError(f"{WORKSPACE_ENV} must be a UUID, got {workspace!r}") from exc
        self.workspace = str(workspace_uuid)

        issuer = conf.get("api_auth", "jwt_issuer", fallback=None)
        if not issuer:
            raise RuntimeError(
                "api_auth.jwt_issuer (AIRFLOW__API_AUTH__JWT_ISSUER) is not configured; "
                "refusing to start"
            )
        self.issuer = issuer

        audience = conf.get("api_auth", "jwt_audience", fallback=None)
        if not audience or audience == "apache-airflow":
            raise RuntimeError(
                "api_auth.jwt_audience (AIRFLOW__API_AUTH__JWT_AUDIENCE) must be set to this "
                "instance's own audience; refusing to start"
            )
        self.audience = audience

        rest_jwks = os.environ.get(REST_JWKS_ENV, "").strip()
        if not rest_jwks:
            raise RuntimeError(f"{REST_JWKS_ENV} is not configured; refusing to start")
        self.rest_jwks = rest_jwks

    @classmethod
    @cache
    def _get_token_validator(cls) -> JWTValidator:
        """REST's validator: Egret's own JWKS (Egret kids only), ES256 only, required claims."""
        return JWTValidator(
            jwks=JWKS(url=os.environ.get(REST_JWKS_ENV, "").strip()),
            audience=conf.get("api_auth", "jwt_audience", fallback=None),
            issuer=conf.get("api_auth", "jwt_issuer", fallback=None),
            algorithm=["ES256"],
            leeway=TOKEN_LEEWAY_SECONDS,
            required_claims=REQUIRED_CLAIMS,
        )

    async def get_user_from_token(self, token: str) -> EgretUser:
        try:
            payload = await self._get_token_validator().avalidated_claims(token)
        except InvalidTokenError as exc:
            log.warning("JWT token is not valid: %s", exc)
            raise
        try:
            self._check_lifetime(payload)
            return self.deserialize_user(payload)
        except (ValueError, KeyError) as exc:
            log.warning("JWT token refused: %s", exc)
            raise InvalidTokenError(str(exc)) from exc

    @staticmethod
    def _number_claim(payload: dict[str, Any], claim: str) -> float:
        value = payload.get(claim)
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise ValueError(f"token claim {claim} must be a number")
        return float(value)

    def _check_lifetime(self, payload: dict[str, Any]) -> None:
        iat = self._number_claim(payload, "iat")
        nbf = self._number_claim(payload, "nbf")
        exp = self._number_claim(payload, "exp")
        lifetime = exp - iat
        if lifetime <= 0 or lifetime > MAX_TOKEN_LIFETIME_SECONDS:
            raise ValueError(
                f"token lifetime must be at most {MAX_TOKEN_LIFETIME_SECONDS} s, "
                f"got {lifetime:g} s"
            )
        now = time.time()
        if iat > now + TOKEN_LEEWAY_SECONDS:
            raise ValueError("token iat is in the future")
        if nbf > now + TOKEN_LEEWAY_SECONDS:
            raise ValueError("token nbf is in the future")

    def deserialize_user(self, token: dict[str, Any]) -> EgretUser:
        missing = [claim for claim in REQUIRED_CLAIMS if token.get(claim) in (None, "")]
        if missing:
            raise ValueError(f"token is missing claims: {', '.join(sorted(missing))}")
        sub = token.get("sub")
        email = token.get("email")
        op = token.get("op")
        workspace = token.get("workspace")
        jti = token.get("jti")
        if not isinstance(sub, str) or not sub:
            raise ValueError("token has no sub")
        if not isinstance(email, str) or not email:
            raise ValueError("token has no email")
        if op not in (READ, OPERATE):
            raise ValueError(f"token op must be read or operate, got {op!r}")
        if not isinstance(jti, str) or not jti:
            raise ValueError("token has no jti")
        if not isinstance(workspace, str):
            raise ValueError("token workspace must be a UUID string")
        try:
            parsed_workspace = uuid.UUID(workspace)
        except ValueError as exc:
            raise ValueError(f"token workspace {workspace!r} is not a UUID") from exc
        if str(parsed_workspace) != self.workspace:
            raise ValueError(f"token workspace {workspace!r} is not this instance's workspace")

        raw_extra = token.get("read_extra", [])
        if raw_extra is None:
            raw_extra = []
        if not isinstance(raw_extra, list) or any(
            not isinstance(extra, str) or extra not in READ_EXTRA_CLAIMS for extra in raw_extra
        ):
            raise ValueError(
                "token read_extra must be a list of: "
                + ", ".join(sorted(READ_EXTRA_CLAIMS))
            )
        return EgretUser(sub=sub, email=email, op=op, read_extra=frozenset(raw_extra))

    def serialize_user(self, user: EgretUser) -> dict[str, Any]:
        return {
            "sub": user.sub,
            "email": user.email,
            "op": user.op,
            "workspace": self.workspace,
            "read_extra": sorted(user.read_extra),
        }

    def revoke_token(self, token: str) -> None:
        """Tokens carry a jti that is not stored; with 120 s lifetime there is nothing to revoke."""
        return None

    def generate_jwt(
        self, user: EgretUser, *, expiration_time_in_seconds: int = 0
    ) -> str:
        raise HTTPException(
            status_code=403, detail="Egret's auth manager does not issue Airflow tokens"
        )

    def generate_api_jwt(
        self, user: EgretUser, *, expiration_time_in_seconds: int = 0
    ) -> str:
        raise HTTPException(
            status_code=403, detail="Egret's auth manager does not issue Airflow tokens"
        )

    def get_jwt_refresh_middleware(self):
        # No cookie is set or refreshed: cookies are not a credential (decision 7).
        return []

    def get_fastapi_middlewares(self):
        return [(EgretAuthMiddleware, {})]

    def get_url_login(self, **kwargs) -> str:
        return ""

    @staticmethod
    def _read_allowed(user: EgretUser, access_entity: Any = None) -> bool:
        if not _is_egret_user(user):
            return False
        entity = _entity_name(access_entity)
        if entity in CLAIMED_DAG_ENTITIES:
            return user.allows(CLAIMED_DAG_ENTITIES[entity])
        return entity in READABLE_DAG_ENTITIES

    @staticmethod
    def _get_only(user: EgretUser, method: Any) -> bool:
        return _is_egret_user(user) and _method_name(method) == "GET"

    def is_authorized_dag(
        self,
        *,
        method: ResourceMethod,
        user: EgretUser,
        access_entity: Any = None,
        details=None,
    ) -> bool:
        if not _is_egret_user(user):
            return False
        method_name = _method_name(method)
        if method_name == "GET":
            return self._read_allowed(user, access_entity)
        if user.op != OPERATE:
            return False
        return (_entity_name(access_entity), method_name) in OPERATE_DAG_WRITES

    def is_authorized_asset(self, *, method: ResourceMethod, user: EgretUser, details=None) -> bool:
        # Asset events, materialise and the asset state store are not in the operate allowlist.
        return self._get_only(user, method)

    def is_authorized_asset_alias(
        self, *, method: ResourceMethod, user: EgretUser, details=None
    ) -> bool:
        return self._get_only(user, method)

    def is_authorized_pool(self, *, method: ResourceMethod, user: EgretUser, details=None) -> bool:
        # Pools are not in the operate allowlist (a pool change changes scheduling for everyone).
        return self._get_only(user, method)

    def is_authorized_configuration(
        self, *, method: ResourceMethod, user: EgretUser, details=None
    ) -> bool:
        return self._get_only(user, method)

    def is_authorized_connection(
        self, *, method: ResourceMethod, user: EgretUser, details=None
    ) -> bool:
        # Egret owns connections (spec 5.5): always refused, even for operate.
        return False

    def is_authorized_variable(
        self, *, method: ResourceMethod, user: EgretUser, details=None
    ) -> bool:
        # Egret owns variables (spec 5.5): always refused, even for operate.
        return False

    def is_authorized_team(
        self, *, method: ResourceMethod, user: EgretUser, details=None
    ) -> bool:
        # Multi-team is off; fail closed if it is ever called.
        return False

    def is_authorized_view(self, *, access_view, user: EgretUser, team_name=None) -> bool:
        return _is_egret_user(user)

    def is_authorized_custom_view(
        self, *, method: ResourceMethod, resource_name: str, user: EgretUser
    ) -> bool:
        return self._get_only(user, method)

    def filter_authorized_menu_items(self, menu_items, *, user: EgretUser):
        if isinstance(user, EgretUser) and user.op == OPERATE:
            return list(menu_items)
        return []
