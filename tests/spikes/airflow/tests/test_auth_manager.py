#!/usr/bin/env python3
"""Unit tests for egret_spike.auth.EgretAuthManager (K-2, decisions 1 to 7).

Runs inside the spike image (Airflow 3.4.1, PyJWT, cryptography) with no cluster and no
metadata database: tokens carry a `jti` that is never stored, so the manager does not look
it up in the database either.

The refusals are tested first: wrong key, the instance key on REST, expired, wrong audience,
wrong issuer, wrong workspace, alg none, HS256 with the public key, no kid, unknown kid,
missing claims, lifetime and issued-at limits, then rotation and the allowlists.
"""
from __future__ import annotations

import asyncio
import json
import os
import sys
import tempfile
import time
import unittest
import uuid
from pathlib import Path

import jwt
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec
from jwt.algorithms import ECAlgorithm

# Allow running straight from the repo checkout: egret_spike lives beside this tests dir.
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "image"))

from airflow.api_fastapi.auth.managers.base_auth_manager import (  # noqa: E402
    ExtendedResourceMethod,
    ResourceMethod,
)
from airflow.api_fastapi.auth.managers.models.resource_details import (  # noqa: E402
    AccessView,
    DagAccessEntity,
)

from egret_spike.auth import EgretAuthManager, EgretUser  # noqa: E402

AUD = "egret-airflow-a"
ISS = "https://egret.example/a"
WORKSPACE = "6f1d3c9a-2b4e-4d8a-9c1f-7a2b3c4d5e6f"

ENV_KEYS = (
    "AIRFLOW__API_AUTH__TRUSTED_JWKS_URL",
    "AIRFLOW__API_AUTH__JWT_AUDIENCE",
    "AIRFLOW__API_AUTH__JWT_ISSUER",
    "AIRFLOW__API_AUTH__JWT_LEEWAY",
    "AIRFLOW__API_AUTH__JWT_ALGORITHM",
    "AIRFLOW__API_AUTH__JWT_SECRET",
    "AIRFLOW__API_AUTH__JWT_PRIVATE_KEY_PATH",
    "EGRET_AIRFLOW_WORKSPACE",
    "EGRET_AIRFLOW_REST_JWKS",
)


def new_key():
    return ec.generate_private_key(ec.SECP256R1())


def jwk(key, kid: str) -> dict:
    data = ECAlgorithm(ECAlgorithm.SHA256).to_jwk(key.public_key(), as_dict=True)
    data["kid"] = kid
    return data


def sign(key, kid: str | None, claims: dict, alg: str = "ES256", key_bytes: bytes | None = None) -> str:
    headers = {} if kid is None else {"kid": kid}
    secret = key_bytes if key_bytes is not None else key
    return jwt.encode(claims, secret, algorithm=alg, headers=headers)


class AuthManagerTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.egret1 = new_key()
        self.egret2 = new_key()
        self.instance1 = new_key()
        self.rogue = new_key()
        self.egret_jwks_path = self.dir / "egret-jwks.json"
        self.write_egret_jwks([jwk(self.egret1, "egret-1")])
        self.saved_env = {k: os.environ.get(k) for k in ENV_KEYS}
        os.environ.update({
            "EGRET_AIRFLOW_REST_JWKS": str(self.egret_jwks_path),
            "AIRFLOW__API_AUTH__JWT_AUDIENCE": AUD,
            "AIRFLOW__API_AUTH__JWT_ISSUER": ISS,
            "EGRET_AIRFLOW_WORKSPACE": WORKSPACE,
        })
        for key in (
            "AIRFLOW__API_AUTH__TRUSTED_JWKS_URL",
            "AIRFLOW__API_AUTH__JWT_ALGORITHM",
            "AIRFLOW__API_AUTH__JWT_SECRET",
            "AIRFLOW__API_AUTH__JWT_PRIVATE_KEY_PATH",
            "AIRFLOW__API_AUTH__JWT_LEEWAY",
        ):
            os.environ.pop(key, None)

    def tearDown(self) -> None:
        for key, value in self.saved_env.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        self.tmp.cleanup()

    def write_egret_jwks(self, keys: list[dict]) -> None:
        self.egret_jwks_path.write_text(json.dumps({"keys": keys}), encoding="utf-8")

    def manager(self) -> EgretAuthManager:
        EgretAuthManager._get_token_validator.cache_clear()
        return EgretAuthManager()

    def claims(self, **overrides) -> dict:
        now = int(time.time())
        base = {
            "sub": "u-1", "email": "ada@example.com", "op": "read",
            "workspace": WORKSPACE, "aud": AUD, "iss": ISS,
            "iat": now, "nbf": now, "exp": now + 60,
            "jti": uuid.uuid4().hex,
        }
        base.update(overrides)
        return base

    def token(self, key=None, kid: str | None = "egret-1", **overrides) -> str:
        return sign(key or self.egret1, kid, self.claims(**overrides))

    def user_from(self, manager: EgretAuthManager, token: str) -> EgretUser:
        return asyncio.run(manager.get_user_from_token(token))

    def assert_refused(self, manager: EgretAuthManager, token: str, text: str = "") -> None:
        with self.assertRaises(jwt.InvalidTokenError) as ctx:
            self.user_from(manager, token)
        if text:
            self.assertIn(text.lower(), str(ctx.exception).lower())

    # ---------------------------------------------------------------- positive
    def test_valid_token_becomes_egret_user(self) -> None:
        manager = self.manager()
        token = self.token(op="operate")
        user = self.user_from(manager, token)
        self.assertEqual(user, EgretUser(sub="u-1", email="ada@example.com", op="operate"))
        self.assertEqual(user.get_id(), "u-1")
        self.assertEqual(user.get_name(), "ada@example.com")

    def test_read_extra_claims_become_user_claims(self) -> None:
        manager = self.manager()
        token = sign(self.egret1, "egret-1", self.claims(read_extra=["xcom", "source"]))
        user = self.user_from(manager, token)
        self.assertEqual(user.read_extra, frozenset({"xcom", "source"}))

    # ---------------------------------------------------------------- decision 1: two key sets
    def test_instance_key_on_rest_refused(self) -> None:
        token = sign(self.instance1, "instance-1", self.claims(op="operate"))
        self.assert_refused(self.manager(), token, "kid")

    def test_wrong_key_refused(self) -> None:
        token = sign(self.rogue, "egret-1", self.claims())
        self.assert_refused(self.manager(), token, "signature")

    def test_expired_refused(self) -> None:
        now = int(time.time())
        token = self.token(iat=now - 120, nbf=now - 120, exp=now - 60)
        self.assert_refused(self.manager(), token, "expired")

    def test_wrong_audience_refused(self) -> None:
        self.assert_refused(self.manager(), self.token(aud="egret-airflow-b"), "audience")

    def test_task_audience_on_rest_refused(self) -> None:
        self.assert_refused(
            self.manager(), self.token(aud="urn:airflow.apache.org:task"), "audience"
        )

    def test_wrong_issuer_refused(self) -> None:
        self.assert_refused(self.manager(), self.token(iss="https://egret.example/b"), "issuer")

    def test_wrong_workspace_refused(self) -> None:
        other = str(uuid.uuid4())
        self.assert_refused(self.manager(), self.token(workspace=other), "workspace")

    def test_slug_workspace_refused(self) -> None:
        self.assert_refused(self.manager(), self.token(workspace="shop"), "workspace")

    def test_alg_none_refused(self) -> None:
        import base64

        def b64(value: bytes) -> str:
            return base64.urlsafe_b64encode(value).rstrip(b"=").decode()

        header = {"alg": "none", "kid": "egret-1"}
        token = f"{b64(json.dumps(header).encode())}.{b64(json.dumps(self.claims()).encode())}."
        self.assert_refused(self.manager(), token)

    def test_hs256_with_public_key_refused(self) -> None:
        import base64
        import hashlib
        import hmac

        def b64(value: bytes) -> str:
            return base64.urlsafe_b64encode(value).rstrip(b"=").decode()

        public_pem = self.egret1.public_key().public_bytes(
            encoding=serialization.Encoding.PEM,
            format=serialization.PublicFormat.SubjectPublicKeyInfo,
        )
        header = {"alg": "HS256", "kid": "egret-1"}
        signing_input = f"{b64(json.dumps(header).encode())}.{b64(json.dumps(self.claims()).encode())}"
        signature = hmac.new(public_pem, signing_input.encode(), hashlib.sha256).digest()
        token = f"{signing_input}.{b64(signature)}"
        self.assert_refused(self.manager(), token)

    def test_no_kid_refused(self) -> None:
        token = sign(self.egret1, None, self.claims())
        self.assert_refused(self.manager(), token, "kid")

    def test_unknown_kid_refused(self) -> None:
        token = sign(self.egret1, "egret-9", self.claims())
        self.assert_refused(self.manager(), token, "kid")

    def test_bad_op_refused(self) -> None:
        self.assert_refused(self.manager(), self.token(op="admin"), "op")

    def test_good_op_and_workspace_must_match_exactly(self) -> None:
        manager = self.manager()
        for bad in (
            self.token(sub=""),
            self.token(email=""),
            self.token(op=""),
            self.token(workspace=""),
            self.token(jti=""),
        ):
            self.assert_refused(manager, bad)

    def test_unknown_read_extra_refused(self) -> None:
        manager = self.manager()
        self.assert_refused(manager, self.token(read_extra=["xcom", "everything"]), "read_extra")
        self.assert_refused(manager, self.token(read_extra="xcom"), "read_extra")

    # ---------------------------------------------------------------- decision 4: claims and lifetime
    def test_each_required_claim_is_required(self) -> None:
        manager = self.manager()
        for claim in (
            "sub", "email", "op", "workspace", "jti", "iat", "nbf", "exp", "iss", "aud",
        ):
            claims = self.claims()
            del claims[claim]
            self.assert_refused(manager, sign(self.egret1, "egret-1", claims), claim)

    def test_lifetime_over_120s_refused(self) -> None:
        now = int(time.time())
        for exp in (now + 121, now + 3600, now + 10 * 365 * 86400):
            token = self.token(iat=now, nbf=now, exp=exp)
            self.assert_refused(self.manager(), token, "lifetime")

    def test_lifetime_of_120s_accepted(self) -> None:
        now = int(time.time())
        token = self.token(iat=now, nbf=now, exp=now + 120)
        self.user_from(self.manager(), token)

    def test_iat_in_the_future_refused_beyond_10s(self) -> None:
        now = int(time.time())
        token = self.token(iat=now + 11, nbf=now, exp=now + 60)
        self.assert_refused(self.manager(), token, "iat")
        accepted = self.token(iat=now + 5, nbf=now, exp=now + 60)
        self.user_from(self.manager(), accepted)

    def test_jti_is_not_stored_so_revoke_changes_nothing(self) -> None:
        manager = self.manager()
        token = self.token()
        manager.revoke_token(token)
        self.assertEqual(self.user_from(manager, token).get_id(), "u-1")

    # ---------------------------------------------------------------- decision 5: fail closed
    def test_missing_or_invalid_config_refuses_to_start(self) -> None:
        cases = [
            ("EGRET_AIRFLOW_WORKSPACE", None, "EGRET_AIRFLOW_WORKSPACE"),
            ("EGRET_AIRFLOW_WORKSPACE", "shop", "uuid"),
            ("AIRFLOW__API_AUTH__JWT_ISSUER", None, "issuer"),
            ("AIRFLOW__API_AUTH__JWT_AUDIENCE", None, "audience"),
            ("AIRFLOW__API_AUTH__JWT_AUDIENCE", "apache-airflow", "audience"),
            ("EGRET_AIRFLOW_REST_JWKS", None, "EGRET_AIRFLOW_REST_JWKS"),
        ]
        for key, value, needle in cases:
            original = os.environ.get(key)
            try:
                if value is None:
                    os.environ.pop(key, None)
                else:
                    os.environ[key] = value
                EgretAuthManager._get_token_validator.cache_clear()
                with self.assertRaises((ValueError, RuntimeError)) as ctx:
                    EgretAuthManager()
                self.assertIn(needle.lower(), str(ctx.exception).lower(), f"{key}={value!r}")
            finally:
                if original is None:
                    os.environ.pop(key, None)
                else:
                    os.environ[key] = original

    # ---------------------------------------------------------------- decision 3: never issues tokens
    def test_manager_never_issues_tokens(self) -> None:
        from fastapi import HTTPException

        manager = self.manager()
        user = EgretUser("u-1", "ada@example.com", "operate")
        for call in (
            lambda: manager.generate_jwt(user),
            lambda: manager.generate_jwt(user, expiration_time_in_seconds=3600),
            lambda: manager.generate_api_jwt(user),
        ):
            with self.assertRaises(HTTPException) as ctx:
                call()
            self.assertEqual(ctx.exception.status_code, 403)

    def test_cookie_refresh_middleware_is_disabled(self) -> None:
        self.assertEqual(self.manager().get_jwt_refresh_middleware(), [])

    # ---------------------------------------------------------------- decision 7: no cookie auth, no UI token route
    def middleware_app(self, manager: EgretAuthManager):
        from fastapi import FastAPI
        from fastapi.testclient import TestClient

        middlewares = manager.get_fastapi_middlewares()
        self.assertTrue(middlewares, "the auth manager must register its middleware")
        app = FastAPI()
        app.state.auth_manager = manager
        for cls, kwargs in middlewares:
            app.add_middleware(cls, **kwargs)

        @app.get("/api/v2/monitor/health")
        def health():
            return {"ok": True}

        @app.get("/api/v2/version")
        def version():
            return {"version": "2"}

        @app.get("/api/v2/dags")
        def dags():
            return {"dags": []}

        @app.get("/ui/auth/me")
        def me():
            return {"id": "u-1"}

        @app.post("/ui/auth/token")
        def ui_token():
            return {"access_token": "would-be-issued"}

        @app.get("/auth/login")
        def login():
            return {"login": True}

        @app.post("/auth/token")
        def auth_token():
            return {"access_token": "would-be-issued"}

        @app.post("/auth/token/cli")
        def auth_token_cli():
            return {"access_token": "would-be-issued"}

        @app.get("/execution/connections")
        def execution_connections():
            return {"connections": []}

        return TestClient(app)

    def test_cookie_only_auth_is_refused_and_public_paths(self) -> None:
        manager = self.manager()
        token = self.token()
        client = self.middleware_app(manager)
        for path in ("/ui/auth/me", "/api/v2/dags"):
            response = client.get(path, cookies={"_token": token})
            self.assertEqual(response.status_code, 401, path)
            response = client.get(path)
            self.assertEqual(response.status_code, 401, path)
            response = client.get(path, headers={"Authorization": f"Bearer {token}"})
            self.assertEqual(response.status_code, 200, path)
        self.assertEqual(client.get("/api/v2/monitor/health").status_code, 200)
        self.assertEqual(client.get("/api/v2/version").status_code, 200)
        self.assertEqual(client.get("/auth/login").status_code, 401)
        self.assertEqual(client.get("/auth/login", headers={"Authorization": f"Bearer {token}"}).status_code, 200)
        self.assertEqual(client.get("/execution/connections").status_code, 200)

    def test_invalid_and_expired_tokens_have_their_codes(self) -> None:
        manager = self.manager()
        client = self.middleware_app(manager)
        now = int(time.time())
        expired = self.token(iat=now - 120, nbf=now - 120, exp=now - 60)
        self.assertEqual(
            client.get("/api/v2/dags", headers={"Authorization": f"Bearer {expired}"}).status_code, 401
        )
        bad = self.token(op="admin")
        self.assertEqual(
            client.get("/api/v2/dags", headers={"Authorization": f"Bearer {bad}"}).status_code, 403
        )
        self.assertEqual(client.post("/ui/auth/token").status_code, 401)

    def test_token_issuing_paths_are_refused_for_every_op(self) -> None:
        manager = self.manager()
        client = self.middleware_app(manager)
        for op in ("read", "operate"):
            token = self.token(op=op)
            headers = {"Authorization": f"Bearer {token}"}
            for method, path in (
                ("POST", "/ui/auth/token"),
                ("POST", "/auth/token"),
                ("POST", "/auth/token/cli"),
            ):
                response = client.request(method, path, headers=headers)
                self.assertEqual(response.status_code, 403, f"{path} op={op}")

    def test_writes_that_share_a_permission_with_mark_are_refused_by_path(self) -> None:
        manager = self.manager()
        app = self.middleware_app(manager)

        @app.app.api_route("/{path:path}", methods=["GET", "PUT", "PATCH", "DELETE"])
        def anything(path: str):
            return {"ok": True}

        headers = {"Authorization": f"Bearer {self.token(op='operate')}"}
        ti = "/api/v2/dags/d/dagRuns/r/taskInstances/t"
        for method, path in (
            ("PUT", f"{ti}/state-store/k"),
            ("PATCH", f"{ti}/state-store/k"),
            ("DELETE", f"{ti}/state-store"),
            ("PUT", "/api/v2/parseDagFile/abc"),
        ):
            self.assertEqual(app.request(method, path, headers=headers).status_code, 403, path)
        for method, path in (
            ("GET", f"{ti}/state-store/k"),
            ("PATCH", ti),
            ("PATCH", "/api/v2/dags/d/dagRuns/r/taskInstances/state-store"),
        ):
            self.assertEqual(app.request(method, path, headers=headers).status_code, 200, path)

    # ---------------------------------------------------------------- rotation still local-only
    def test_rotation_local_jwks_is_read_once(self) -> None:
        manager1 = self.manager()
        self.user_from(manager1, self.token())
        # Add egret-2 to the file: the already-loaded validator does not re-read a local JWKS.
        self.write_egret_jwks([jwk(self.egret1, "egret-1"), jwk(self.egret2, "egret-2")])
        self.assert_refused(manager1, sign(self.egret2, "egret-2", self.claims()), "kid")
        # A new validator (an API server restart) accepts egret-2.
        manager2 = self.manager()
        self.user_from(manager2, sign(self.egret2, "egret-2", self.claims()))
        # Remove egret-1 from the file: the old validators still accept it; a new one refuses it.
        self.write_egret_jwks([jwk(self.egret2, "egret-2")])
        self.user_from(manager1, self.token())
        manager3 = self.manager()
        self.user_from(manager3, sign(self.egret2, "egret-2", self.claims()))
        self.assert_refused(manager3, self.token(), "kid")

    # ---------------------------------------------------------------- decision 6: read
    def test_read_allows_get_except_claimed_entities(self) -> None:
        manager = self.manager()
        user = EgretUser("u-1", "ada@example.com", "read")
        for entity in (
            None, DagAccessEntity.RUN, DagAccessEntity.TASK, DagAccessEntity.TASK_LOGS,
            DagAccessEntity.VERSION, DagAccessEntity.DEPENDENCIES, DagAccessEntity.WARNING,
            DagAccessEntity.AUDIT_LOG, DagAccessEntity.HITL_DETAIL,
        ):
            self.assertTrue(
                manager.is_authorized_dag(method=ResourceMethod.GET, access_entity=entity, user=user),
                entity,
            )
        for check in (
            manager.is_authorized_asset,
            manager.is_authorized_asset_alias,
            manager.is_authorized_pool,
            manager.is_authorized_configuration,
        ):
            self.assertTrue(check(method=ResourceMethod.GET, user=user))
            for m in (ResourceMethod.POST, ResourceMethod.PUT, ResourceMethod.DELETE):
                self.assertFalse(check(method=m, user=user))
        self.assertTrue(manager.is_authorized_view(access_view=AccessView.DOCS, user=user))
        self.assertTrue(manager.authorize_view(access_view=AccessView.AUDIT_LOGS_ALL, user=user))
        self.assertTrue(manager.is_authorized_custom_view(method=ResourceMethod.GET, resource_name="x", user=user))
        self.assertFalse(manager.is_authorized_custom_view(method="can_do", resource_name="x", user=user))

    def test_read_without_claim_has_no_xcom_rendered_or_dag_source(self) -> None:
        manager = self.manager()
        for op in ("read", "operate"):
            user = EgretUser("u-1", "ada@example.com", op)
            for entity, claim in (
                (DagAccessEntity.XCOM, "xcom"),
                (DagAccessEntity.TASK_INSTANCE, "rendered"),
                (DagAccessEntity.CODE, "source"),
            ):
                self.assertFalse(
                    manager.is_authorized_dag(method=ResourceMethod.GET, access_entity=entity, user=user),
                    f"{op} {entity}",
                )
                granted = EgretUser("u-1", "ada@example.com", op, read_extra=frozenset({claim}))
                self.assertTrue(
                    manager.is_authorized_dag(method=ResourceMethod.GET, access_entity=entity, user=granted),
                    f"{op} {entity} with {claim}",
                )

    # ---------------------------------------------------------------- decision 6: operate allowlist
    def test_operate_allowlist_writes(self) -> None:
        manager = self.manager()
        user = EgretUser("u-1", "ada@example.com", "operate")
        allowed = [
            (ResourceMethod.PUT, None),                      # pause/unpause a Dag
            (ResourceMethod.POST, DagAccessEntity.RUN),      # trigger; backfill create / dry run
            (ResourceMethod.PUT, DagAccessEntity.RUN),       # clear/patch runs; backfill pause
            (ResourceMethod.PUT, DagAccessEntity.TASK_INSTANCE),  # clear/mark tasks
        ]
        for method, entity in allowed:
            self.assertTrue(
                manager.is_authorized_dag(method=method, access_entity=entity, user=user),
                f"{method} {entity}",
            )

    def test_unknown_access_entity_is_refused(self) -> None:
        manager = self.manager()
        for op in ("read", "operate"):
            user = EgretUser("u-1", "ada@example.com", op)
            self.assertFalse(
                manager.is_authorized_dag(
                    method=ResourceMethod.GET, access_entity="SOMETHING_NEW", user=user
                ),
                op,
            )

    def test_operate_refusals(self) -> None:
        manager = self.manager()
        user = EgretUser("u-1", "ada@example.com", "operate")
        refused = [
            (ResourceMethod.DELETE, None),                      # delete a Dag
            (ResourceMethod.POST, None),
            (ResourceMethod.DELETE, DagAccessEntity.RUN),       # delete a run
            (ResourceMethod.DELETE, DagAccessEntity.TASK_INSTANCE),
            (ResourceMethod.POST, DagAccessEntity.TASK),
            (ResourceMethod.PUT, DagAccessEntity.TASK),
            (ResourceMethod.GET, DagAccessEntity.XCOM),         # without the xcom claim
            (ResourceMethod.POST, DagAccessEntity.XCOM),
            (ResourceMethod.PUT, DagAccessEntity.XCOM),
            (ResourceMethod.DELETE, DagAccessEntity.XCOM),
            (ResourceMethod.PUT, DagAccessEntity.CODE),
            (ResourceMethod.PUT, DagAccessEntity.TASK_LOGS),
            (ResourceMethod.PUT, DagAccessEntity.HITL_DETAIL),  # not in the operate list
        ]
        for method, entity in refused:
            self.assertFalse(
                manager.is_authorized_dag(method=method, access_entity=entity, user=user),
                f"{method} {entity}",
            )
        for method in (ResourceMethod.GET, ResourceMethod.POST, ResourceMethod.PUT, ResourceMethod.DELETE):
            if method != ResourceMethod.GET:
                self.assertFalse(manager.is_authorized_asset(method=method, user=user), method)
                self.assertFalse(manager.is_authorized_asset_alias(method=method, user=user), method)
                self.assertFalse(manager.is_authorized_pool(method=method, user=user), method)
                self.assertFalse(manager.is_authorized_configuration(method=method, user=user), method)
        self.assertTrue(manager.is_authorized_pool(method=ResourceMethod.GET, user=user))
        self.assertTrue(manager.is_authorized_configuration(method=ResourceMethod.GET, user=user))

    def test_read_cannot_write_anything(self) -> None:
        manager = self.manager()
        user = EgretUser("u-1", "ada@example.com", "read")
        for method in (ResourceMethod.POST, ResourceMethod.PUT, ResourceMethod.DELETE):
            for entity in (None, DagAccessEntity.RUN, DagAccessEntity.TASK_INSTANCE, DagAccessEntity.HITL_DETAIL):
                self.assertFalse(
                    manager.is_authorized_dag(method=method, access_entity=entity, user=user),
                    f"{method} {entity}",
                )
        self.assertFalse(
            manager.is_authorized_dag(method=ExtendedResourceMethod.MENU, access_entity=None, user=user)
        )

    def test_connections_and_variables_always_refused(self) -> None:
        manager = self.manager()
        for op in ("read", "operate"):
            user = EgretUser("u-1", "ada@example.com", op)
            for method in (ResourceMethod.GET, ResourceMethod.POST, ResourceMethod.PUT, ResourceMethod.DELETE):
                self.assertFalse(manager.is_authorized_connection(method=method, user=user))
                self.assertFalse(manager.is_authorized_variable(method=method, user=user))

    def test_view_allowed_for_both_classes(self) -> None:
        manager = self.manager()
        for op in ("read", "operate"):
            user = EgretUser("u-1", "ada@example.com", op)
            self.assertTrue(manager.is_authorized_view(access_view=None, user=user))


if __name__ == "__main__":
    unittest.main(verbosity=2)
