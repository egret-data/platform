"""The tokens Egret signs for one instance's API, and the public keys that check them.

A token is ES256 with a `kid` and the claims below; `aud` is the instance id, `op` is "read" or
"operate", and the optional `read_extra` names what a read may also see.
"""
import json
import time

import jwt

ISSUER = "egret"
MAX_LIFETIME = 120
LEEWAY = 30
MAX_LENGTH = 4096
LATEST = 1e12  # no time claim is later; NaN and infinity fail the comparison too
OPERATIONS = ("read", "operate")
EXTRAS = frozenset({"xcom", "rendered", "source", "logs"})
REQUIRED = ("iss", "aud", "sub", "workspace", "op", "jti", "iat", "nbf", "exp")


def load_keys(path):
    """The public keys of a JWKS file, by kid. Anything else in the file is an error."""
    with open(path, encoding="utf-8") as handle:
        entries = json.load(handle)["keys"]
    keys = {}
    for entry in entries:
        kid = entry.get("kid")
        if not isinstance(kid, str) or not kid or kid in keys:
            raise ValueError("every key needs a kid of its own")
        if entry.get("kty") != "EC" or entry.get("crv") != "P-256" or "d" in entry:
            raise ValueError(f"key {kid!r} is not a public P-256 key")
        keys[kid] = jwt.PyJWK(entry, algorithm="ES256").key
    if not keys:
        raise ValueError("the key file has no key")
    return keys


def verify(token, keys, audience, workspace):
    """The claims of a token made for this instance; raises jwt.InvalidTokenError otherwise."""
    if len(token) > MAX_LENGTH:
        raise jwt.InvalidTokenError("token is too long")
    kid = jwt.get_unverified_header(token).get("kid")
    key = keys.get(kid) if isinstance(kid, str) else None
    if key is None:
        raise jwt.InvalidTokenError("token names no known key")
    claims = jwt.decode(
        token,
        key,
        algorithms=["ES256"],
        issuer=ISSUER,
        leeway=LEEWAY,
        options={
            "require": list(REQUIRED),
            "verify_signature": True,
            "verify_exp": True,
            "verify_nbf": True,
            "verify_iss": True,
            # Checked below: the audience must be this instance alone, and the times numbers.
            "verify_aud": False,
            "verify_iat": False,
        },
    )
    now = time.time()
    iat = claims.get("iat")
    nbf, exp = claims.get("nbf", iat), claims.get("exp", iat)
    if not all(type(value) in (int, float) and 0 <= value < LATEST for value in (iat, nbf, exp)):
        raise jwt.InvalidTokenError("iat, nbf and exp must be finite numbers")
    if exp - iat > MAX_LIFETIME:
        raise jwt.InvalidTokenError("token lives too long")
    if iat > now + LEEWAY:
        raise jwt.InvalidTokenError("token is from the future")
    if claims["aud"] != audience:
        raise jwt.InvalidTokenError("token is for another audience")
    if claims["workspace"] != workspace:
        raise jwt.InvalidTokenError("token is for another workspace")
    if claims["op"] not in OPERATIONS:
        raise jwt.InvalidTokenError("unknown operation")
    if not isinstance(claims["sub"], str) or not claims["sub"]:
        raise jwt.InvalidTokenError("token names no user")
    extra = claims.get("read_extra", [])
    if not isinstance(extra, list) or not all(isinstance(e, str) and e in EXTRAS for e in extra):
        raise jwt.InvalidTokenError("unknown read_extra")
    return claims
