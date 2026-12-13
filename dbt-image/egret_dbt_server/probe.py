"""Readiness probe for a pod that serves mTLS: `python -m egret_dbt_server.probe <port>`.

kubelet cannot present egret's client certificate, so the probe checks what it can: the server
accepts the connection and finishes a TLS 1.3 handshake whose certificate chains to the pod's CA.
The server then closes the connection (no client certificate), which is the expected answer.
Exit 0 = ready.
"""

import socket
import ssl
import sys


def probe(port, ca, host="127.0.0.1", timeout=3):
    ctx = ssl.create_default_context(cafile=ca)
    ctx.check_hostname = False  # the certificate names the session, not 127.0.0.1
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    with socket.create_connection((host, port), timeout=timeout) as raw:
        with ctx.wrap_socket(raw, server_hostname=None):
            return True


def main(argv=None):
    import os

    argv = sys.argv[1:] if argv is None else argv
    if len(argv) != 1:
        print("usage: probe <port>", file=sys.stderr)
        return 2
    ca = os.environ.get("EGRET_DBT_TLS_CA", "")
    if not ca:
        print("EGRET_DBT_TLS_CA is not set", file=sys.stderr)
        return 2
    try:
        probe(int(argv[0]), ca)
    except (OSError, ssl.SSLError) as e:
        print(f"not ready: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
