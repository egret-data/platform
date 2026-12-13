import os
import sys

from . import tls as tlsmod
from .server import serve


def main():
    if os.environ.get("EGRET_DBT_ROLE") == "gitd":
        # Dev launcher: the second process of the pod profile is the git sidecar.
        from . import gitd

        return gitd.main()
    token = os.environ.get("EGRET_DBT_TOKEN", "")
    if len(token) < 16:
        print("EGRET_DBT_TOKEN is missing or too short", file=sys.stderr)
        return 2
    port = int(os.environ.get("EGRET_DBT_PORT", "8080"))
    ws = os.environ.get("EGRET_DBT_WORKSPACE", "/workspace")
    try:
        tls_ctx = tlsmod.context_from_env()
    except tlsmod.TlsConfigError as e:
        print(str(e), file=sys.stderr)
        return 2
    # Same-uid processes (dbt, user macros) must not read this server's environ or memory: the
    # bearer and the git grant handle are in them.
    from .gitd import harden_process

    harden_process()
    # The token must not leak to children (git, dbt, user macros that read the environment).
    os.environ.pop("EGRET_DBT_TOKEN", None)
    # The working copy is shared with the git sidecar (another uid, same group).
    os.umask(0o002)
    srv = serve(os.environ.get("EGRET_DBT_HOST", "0.0.0.0"), port, ws, token, tls_ctx)
    # `EGRET_DBT_PORT=0` + `EGRET_DBT_PORT_FILE`: the server binds a free port itself and reports
    # it (atomically), so egret never sends the bearer to a process that grabbed a reserved port.
    port_file = os.environ.get("EGRET_DBT_PORT_FILE")
    if port_file:
        tmp = port_file + ".tmp"
        with open(tmp, "w") as f:
            f.write(str(srv.server_address[1]))
        os.replace(tmp, port_file)
    srv.serve_forever()
    return 0


if __name__ == "__main__":
    sys.exit(main())
