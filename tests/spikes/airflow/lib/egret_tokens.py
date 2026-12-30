#!/usr/bin/env python3
"""Generate EC keys, a JWKS file and Egret-signed JWTs for the A0 spikes (K-2, K-4).

Keys are generated at run time into the spike's private state directory and never committed.

    egret_tokens.py ec-key --out key.pem
    egret_tokens.py jwks --out jwks.json --key egret-1=egret-1.pub.pem [--key ...]
    egret_tokens.py sign --key egret-1.pem --kid egret-1 --aud egret-airflow-a \
        --iss https://egret.example/a --sub u-1 --email ada@example.com --op read \
        --workspace shop [--exp-in 60] [--iat-offset 0] [--alg ES256|HS256|none] [--no-kid]
"""
from __future__ import annotations

import argparse
import base64
import json
import sys
import time
import uuid
from pathlib import Path

import jwt
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec, ed25519, rsa
from jwt.algorithms import ECAlgorithm, OKPAlgorithm, RSAAlgorithm


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def generate_ec_key(path: Path) -> None:
    key = ec.generate_private_key(ec.SECP256R1())
    pem = key.private_bytes(
        encoding=serialization.Encoding.PEM,
        format=serialization.PrivateFormat.PKCS8,
        encryption_algorithm=serialization.NoEncryption(),
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(pem)
    path.chmod(0o600)


def load_public(path: Path):
    data = path.read_bytes()
    if b"PRIVATE KEY" in data:
        return serialization.load_pem_private_key(data, password=None).public_key()
    return serialization.load_pem_public_key(data)


def public_jwk(path: Path, kid: str) -> dict:
    key = load_public(path)
    if isinstance(key, ec.EllipticCurvePublicKey):
        jwk = ECAlgorithm(ECAlgorithm.SHA256).to_jwk(key, as_dict=True)
    elif isinstance(key, rsa.RSAPublicKey):
        jwk = RSAAlgorithm(RSAAlgorithm.SHA256).to_jwk(key, as_dict=True)
    elif isinstance(key, ed25519.Ed25519PublicKey):
        jwk = OKPAlgorithm().to_jwk(key, as_dict=True)
    else:
        raise SystemExit(f"unsupported key type in {path}: {type(key)}")
    jwk["kid"] = kid
    return jwk


def cmd_jwks(args: argparse.Namespace) -> int:
    keys = []
    for spec in args.key:
        kid, sep, path = spec.partition("=")
        if not sep or not kid or not path:
            raise SystemExit(f"--key wants KID=PATH, got {spec!r}")
        keys.append(public_jwk(Path(path), kid))
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps({"keys": keys}, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return 0


def cmd_sign(args: argparse.Namespace) -> int:
    now = int(time.time()) + args.iat_offset
    claims = {
        "sub": args.sub,
        "email": args.email,
        "op": args.op,
        "workspace": args.workspace,
        "aud": args.aud,
        "iss": args.iss,
        "iat": now,
        "nbf": now,
        "exp": now + args.exp_in,
        # Every token carries a fresh jti (required, never stored: lifetime is at most 120 s).
        "jti": args.jti or uuid.uuid4().hex,
    }
    if args.claims:
        claims.update(json.loads(args.claims))
    key_bytes = Path(args.key).read_bytes()
    header = {"kid": args.kid} if not args.no_kid else {}
    if args.alg == "none":
        unsigned = f"{b64url(json.dumps({'alg': 'none', **header}).encode())}." \
                   f"{b64url(json.dumps(claims).encode())}."
        print(unsigned)
        return 0
    if args.alg == "HS256":
        # Deliberate attack for the spike: HMAC with the public key bytes as the secret.
        # Built by hand: newer PyJWT refuses an asymmetric PEM as an HMAC secret when encoding.
        import hashlib
        import hmac

        signing_input = f"{b64url(json.dumps({'alg': 'HS256', **header}).encode())}." \
                        f"{b64url(json.dumps(claims).encode())}"
        signature = hmac.new(key_bytes, signing_input.encode(), hashlib.sha256).digest()
        print(f"{signing_input}.{b64url(signature)}")
        return 0
    key = serialization.load_pem_private_key(key_bytes, password=None)
    token = jwt.encode(claims, key, algorithm=args.alg, headers=header)
    print(token)
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)

    ec_key = sub.add_parser("ec-key")
    ec_key.add_argument("--out", required=True)
    ec_key.set_defaults(func=lambda a: generate_ec_key(Path(a.out)) or 0)

    jwks = sub.add_parser("jwks")
    jwks.add_argument("--out", required=True)
    jwks.add_argument("--key", action="append", required=True, help="KID=PATH")
    jwks.set_defaults(func=cmd_jwks)

    sign = sub.add_parser("sign")
    sign.add_argument("--key", required=True)
    sign.add_argument("--kid", default="egret-1")
    sign.add_argument("--aud", default="egret-airflow-a")
    sign.add_argument("--iss", default="https://egret.example/a")
    sign.add_argument("--sub", default="u-1")
    sign.add_argument("--email", default="ada@example.com")
    sign.add_argument("--op", default="read")
    sign.add_argument("--workspace", default="shop")
    sign.add_argument("--exp-in", type=int, default=60)
    sign.add_argument("--iat-offset", type=int, default=0)
    sign.add_argument("--alg", default="ES256", choices=["ES256", "HS256", "none"])
    sign.add_argument("--no-kid", action="store_true")
    sign.add_argument("--jti", default="")
    sign.add_argument("--claims", default="", help="JSON object merged into the claims")
    sign.set_defaults(func=cmd_sign)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
