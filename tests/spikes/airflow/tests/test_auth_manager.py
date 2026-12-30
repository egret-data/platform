#!/usr/bin/env python3
"""Unit tests for egret_spike.auth.EgretAuthManager (K-2).

Runs inside the spike image (Airflow 3.4.1, PyJWT, cryptography) with no cluster and no
metadata database: tokens carry no `jti`, so Airflow's revoked-token lookup is skipped.

The refusals are tested first: wrong key, expired, wrong audience, wrong issuer, wrong
workspace, alg none, HS256 with the public key, no kid, unknown kid, then rotation.
"""
from __future__ import annotations

import asyncio
import json
import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

import jwt
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec
from jwt.algorithms import ECAlgorithm

# Allow running straight from the repo checkout: egret_spike lives beside this tests dir.
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "image"))

from airflow.api_fastapi.auth.managers.base_auth_manager import ResourceMethod  # noqa: E402

from egret_spike.auth import EgretAuthManager, EgretUser  # noqa: E402

AUD = "egret-airflow-a"
ISS = "https://egret.example/a"
WORKSPACE = "shop"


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
        self.jwks_path = self.dir / "jwks.json"
        self.write_jwks([jwk(self.egret1, "egret-1"), jwk(self.instance1, "instance-1")])
        self.saved_env = {
            k: os.environ.get(k) for k in (
                "AIRFLOW__API_AUTH__TRUSTED_JWKS_URL", "AIRFLOW__API_AUTH__JWT_AUDIENCE",
                "AIRFLOW__API_AUTH__JWT_ISSUER", "AIRFLOW__API_AUTH__JWT_LEEWAY",
                "AIRFLOW__API_AUTH__JWT_ALGORITHM", "AIRFLOW__API_AUTH__JWT_SECRET",
                "AIRFLOW__API_AUTH__JWT_PRIVATE_KEY_PATH", "EGRET_AIRFLOW_WORKSPACE",
            )
        }
        os.environ.update({
            "AIRFLOW__API_AUTH__TRUSTED_JWKS_URL": str(self.jwks_path),
            "AIRFLOW__API_AUTH__JWT_AUDIENCE": AUD,
            "AIRFLOW__API_AUTH__JWT_ISSUER": ISS,
            "AIRFLOW__API_AUTH__JWT_LEEWAY": "0",
            "EGRET_AIRFLOW_WORKSPACE": WORKSPACE,
        })
        for key in ("AIRFLOW__API_AUTH__JWT_ALGORITHM", "AIRFLOW__API_AUTH__JWT_SECRET",
                    "AIRFLOW__API_AUTH__JWT_PRIVATE_KEY_PATH"):
            os.environ.pop(key, None)

    def tearDown(self) -> None:
        for key, value in self.saved_env.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        self.tmp.cleanup()

    def write_jwks(self, keys: list[dict]) -> None:
        self.jwks_path.write_text(json.dumps({"keys": keys}), encoding="utf-8")

    def manager(self) -> EgretAuthManager:
        EgretAuthManager._get_token_validator.cache_clear()
        return EgretAuthManager()

    def claims(self, **overrides) -> dict:
        now = int(time.time())
        base = {
            "sub": "u-1", "email": "ada@example.com", "op": "read",
            "workspace": WORKSPACE, "aud": AUD, "iss": ISS,
            "iat": now, "nbf": now, "exp": now + 60,
        }
        base.update(overrides)
        return base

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
        token = sign(self.egret1, "egret-1", self.claims(op="operate"))
        user = self.user_from(manager, token)
        self.assertEqual(user, EgretUser(sub="u-1", email="ada@example.com", op="operate"))
        self.assertEqual(user.get_id(), "u-1")
        self.assertEqual(user.get_name(), "ada@example.com")

    # ---------------------------------------------------------------- refusals first
    def test_wrong_key_refused(self) -> None:
        token = sign(self.rogue, "egret-1", self.claims())
        self.assert_refused(self.manager(), token, "signature")

    def test_expired_refused(self) -> None:
        now = int(time.time())
        token = sign(self.egret1, "egret-1", self.claims(iat=now - 120, nbf=now - 120, exp=now - 60))
        self.assert_refused(self.manager(), token, "expired")

    def test_wrong_audience_refused(self) -> None:
        token = sign(self.egret1, "egret-1", self.claims(aud="egret-airflow-b"))
        self.assert_refused(self.manager(), token, "audience")

    def test_wrong_issuer_refused(self) -> None:
        token = sign(self.egret1, "egret-1", self.claims(iss="https://egret.example/b"))
        self.assert_refused(self.manager(), token, "issuer")

    def test_wrong_workspace_refused(self) -> None:
        token = sign(self.egret1, "egret-1", self.claims(workspace="other"))
        self.assert_refused(self.manager(), token, "workspace")

    def test_missing_workspace_config_refuses_all_tokens(self) -> None:
        os.environ.pop("EGRET_AIRFLOW_WORKSPACE")
        manager = self.manager()
        token = sign(self.egret1, "egret-1", self.claims())
        self.assert_refused(manager, token, "EGRET_AIRFLOW_WORKSPACE")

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
        token = sign(self.egret1, "egret-1", self.claims(op="admin"))
        self.assert_refused(self.manager(), token, "op")

    def test_missing_sub_refused(self) -> None:
        claims = self.claims()
        del claims["sub"]
        self.assert_refused(self.manager(), sign(self.egret1, "egret-1", claims), "sub")

    def test_missing_email_refused(self) -> None:
        claims = self.claims()
        del claims["email"]
        self.assert_refused(self.manager(), sign(self.egret1, "egret-1", claims), "email")

    # ---------------------------------------------------------------- rotation
    def test_rotation_local_jwks_is_read_once(self) -> None:
        manager1 = self.manager()
        self.user_from(manager1, sign(self.egret1, "egret-1", self.claims()))
        # Add egret-2 to the file: the already-loaded validator does not re-read a local JWKS.
        self.write_jwks([
            jwk(self.egret1, "egret-1"), jwk(self.instance1, "instance-1"),
            jwk(self.egret2, "egret-2"),
        ])
        self.assert_refused(manager1, sign(self.egret2, "egret-2", self.claims()), "kid")
        # A new validator (an API server restart) accepts egret-2.
        manager2 = self.manager()
        self.user_from(manager2, sign(self.egret2, "egret-2", self.claims()))
        # Remove egret-1 from the file: the old validators still accept it; a new one refuses it.
        self.write_jwks([jwk(self.instance1, "instance-1"), jwk(self.egret2, "egret-2")])
        self.user_from(manager1, sign(self.egret1, "egret-1", self.claims()))
        manager3 = self.manager()
        self.user_from(manager3, sign(self.egret2, "egret-2", self.claims()))
        self.assert_refused(manager3, sign(self.egret1, "egret-1", self.claims()), "kid")

    # ---------------------------------------------------------------- authorization
    def test_read_allows_get_only(self) -> None:
        manager = self.manager()
        user = EgretUser("u-1", "ada@example.com", "read")
        for check in (
            manager.is_authorized_dag, manager.is_authorized_asset,
            manager.is_authorized_asset_alias, manager.is_authorized_pool,
            manager.is_authorized_configuration,
        ):
            self.assertTrue(check(method=ResourceMethod.GET, user=user))
            for method in (ResourceMethod.POST, ResourceMethod.PUT, ResourceMethod.DELETE):
                self.assertFalse(check(method=method, user=user))
        self.assertTrue(manager.is_authorized_custom_view(
            method=ResourceMethod.GET, resource_name="x", user=user))
        self.assertFalse(manager.is_authorized_custom_view(
            method="can_do", resource_name="x", user=user))

    def test_operate_allows_every_method(self) -> None:
        manager = self.manager()
        user = EgretUser("u-1", "ada@example.com", "operate")
        for method in (ResourceMethod.GET, ResourceMethod.POST, ResourceMethod.PUT, ResourceMethod.DELETE):
            self.assertTrue(manager.is_authorized_dag(method=method, user=user))
            self.assertTrue(manager.is_authorized_asset(method=method, user=user))
            self.assertTrue(manager.is_authorized_asset_alias(method=method, user=user))
            self.assertTrue(manager.is_authorized_pool(method=method, user=user))
            self.assertTrue(manager.is_authorized_configuration(method=method, user=user))
            self.assertTrue(manager.is_authorized_custom_view(
                method=method, resource_name="x", user=user))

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
