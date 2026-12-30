"""Egret's Airflow auth manager for the K-2 spike (spec 5.1).

A REST token signed by Egret carries:
  sub        acting user id
  email      acting user email
  op         "read" or "operate" - the only operation class in the token
  workspace  the Egret workspace this instance belongs to (must equal
             EGRET_AIRFLOW_WORKSPACE; fail closed when the setting is missing)

Signature, issuer, audience and expiry are validated by Airflow's own JWTValidator before
`deserialize_user` runs (api_auth.trusted_jwks_url, api_auth.jwt_audience, api_auth.jwt_issuer).
This class is a second check, not the policy: GET is allowed for `read`, every method for
`operate`, and connections and variables are always refused because Egret owns them (spec 5.5).
"""
from __future__ import annotations

import os
from dataclasses import dataclass
from typing import Any

from airflow.api_fastapi.auth.managers.base_auth_manager import (
    BaseAuthManager,
    BaseUser,
    ResourceMethod,
)

READ = "read"
OPERATE = "operate"
WORKSPACE_ENV = "EGRET_AIRFLOW_WORKSPACE"


@dataclass(frozen=True)
class EgretUser(BaseUser):
    sub: str
    email: str
    op: str

    def get_id(self) -> str:
        return self.sub

    def get_name(self) -> str:
        return self.email


class EgretAuthManager(BaseAuthManager[EgretUser]):
    """Turns Egret-signed REST tokens into an EgretUser and checks the operation class."""

    def __init__(self) -> None:
        super().__init__()
        self.workspace = os.environ.get(WORKSPACE_ENV, "")

    def deserialize_user(self, token: dict[str, Any]) -> EgretUser:
        sub = token.get("sub")
        email = token.get("email")
        op = token.get("op")
        workspace = token.get("workspace")
        if not isinstance(sub, str) or not sub:
            raise ValueError("token has no sub")
        if not isinstance(email, str) or not email:
            raise ValueError("token has no email")
        if op not in (READ, OPERATE):
            raise ValueError(f"token op must be read or operate, got {op!r}")
        expected = self.workspace or os.environ.get(WORKSPACE_ENV, "")
        if not expected:
            raise ValueError(f"{WORKSPACE_ENV} is not configured; refusing the token")
        if workspace != expected:
            raise ValueError(f"token workspace {workspace!r} is not this instance's workspace")
        return EgretUser(sub=sub, email=email, op=op)

    def serialize_user(self, user: EgretUser) -> dict[str, Any]:
        return {
            "sub": user.sub,
            "email": user.email,
            "op": user.op,
            "workspace": self.workspace or os.environ.get(WORKSPACE_ENV, ""),
        }

    def get_url_login(self, **kwargs) -> str:
        return ""

    @staticmethod
    def _allowed(user: EgretUser, method: Any) -> bool:
        if not isinstance(user, EgretUser):
            return False
        if user.op == OPERATE:
            return True
        if user.op == READ:
            return str(method) == str(ResourceMethod.GET)
        return False

    def is_authorized_dag(
        self,
        *,
        method: ResourceMethod,
        user: EgretUser,
        access_entity=None,
        details=None,
    ) -> bool:
        return self._allowed(user, method)

    def is_authorized_asset(self, *, method: ResourceMethod, user: EgretUser, details=None) -> bool:
        return self._allowed(user, method)

    def is_authorized_asset_alias(
        self, *, method: ResourceMethod, user: EgretUser, details=None
    ) -> bool:
        return self._allowed(user, method)

    def is_authorized_pool(self, *, method: ResourceMethod, user: EgretUser, details=None) -> bool:
        return self._allowed(user, method)

    def is_authorized_configuration(
        self, *, method: ResourceMethod, user: EgretUser, details=None
    ) -> bool:
        return self._allowed(user, method)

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

    def is_authorized_view(self, *, access_view, user: EgretUser, team_name=None) -> bool:
        return isinstance(user, EgretUser) and user.op in (READ, OPERATE)

    def is_authorized_custom_view(
        self, *, method: ResourceMethod, resource_name: str, user: EgretUser
    ) -> bool:
        return self._allowed(user, method)

    def filter_authorized_menu_items(self, menu_items, *, user: EgretUser):
        if isinstance(user, EgretUser) and user.op == OPERATE:
            return list(menu_items)
        return []
