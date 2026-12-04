#!/usr/bin/env python3
"""P0 spike: mint an `aud:engine` JWT for a username exactly like
crates/egret-bin/src/engine_minter.rs::engine_claims (iss/sub/preferred_username/groups/aud/iat/exp),
signed with the newest active key of the demo stack's `catalog.oidc_signing_keys`.

DEMO ONLY: reads the private key through `docker exec` into the demo Postgres. In P1 the egret
server mints in-process (MachineIdpEngineMinter) and passes the token to the pod per command.

usage: mint_engine_token.py USERNAME [TTL_SECONDS] [GROUP ...]   (prints the JWT)
"""
import subprocess, sys, time
import jwt  # PyJWT[crypto]

PG = ["docker", "exec", "egret-demo-postgres-1", "psql", "-U", "egret", "-d", "egret", "-At"]
ISSUER = "http://egret.localtest.me:8080"  # from /.well-known/openid-configuration (Trino does not check iss)

def psql(sql):
    return subprocess.check_output(PG + ["-c", sql], text=True).rstrip("\n")

def active_key():
    where = "from catalog.oidc_signing_keys where retired_at is null order by created_at desc limit 1"
    return psql("select kid " + where), psql("select private_pem " + where)

def main():
    user = sys.argv[1]
    ttl = int(sys.argv[2]) if len(sys.argv) > 2 else 900
    groups = sys.argv[3:]
    kid, pem = active_key()
    iat = int(time.time())
    claims = {"iss": ISSUER, "sub": user, "preferred_username": user, "groups": groups,
              "aud": "engine", "iat": iat, "exp": iat + ttl}
    print(jwt.encode(claims, pem, algorithm="RS256", headers={"kid": kid}))

main()
