"""mTLS for the TCP listeners egret calls (#961).

On Kubernetes egret mounts `tls.crt`, `tls.key` and `ca.crt` (from the session Secret) into
`EGRET_DBT_TLS_DIR`. The session server and the git sidecar then wrap each accepted connection
in TLS and require a client certificate signed by that CA whose subject CN is `egret-control`.
The bearer stays: the certificate is the first layer, the bearer the second.

Without `EGRET_DBT_TLS_DIR` (the subprocess launcher: loopback only) nothing changes and the
listeners stay plain HTTP. With the variable set but the files missing or unreadable, startup
fails: it never falls back to plain HTTP.
"""
import os
import ssl
import sys

# The only identity egret presents (`egret-control`); anything else the CA signed is refused.
CLIENT_CN = "egret-control"
HANDSHAKE_TIMEOUT = 10.0


def context_from_env():
    """The server context for `EGRET_DBT_TLS_DIR`, or None when TLS is not configured."""
    d = os.environ.get("EGRET_DBT_TLS_DIR", "").strip()
    return server_context(d) if d else None


def server_context(directory):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    ctx.verify_mode = ssl.CERT_REQUIRED
    ctx.load_verify_locations(cafile=os.path.join(directory, "ca.crt"))
    ctx.load_cert_chain(os.path.join(directory, "tls.crt"), os.path.join(directory, "tls.key"))
    return ctx


def peer_cn(cert):
    """The commonName of `SSLSocket.getpeercert()`'s subject, or None."""
    for rdn in (cert or {}).get("subject", ()):
        for key, value in rdn:
            if key == "commonName":
                return value
    return None


class TlsServerMixin:
    """Put before a `socketserver` class. `tls_context` None keeps plain HTTP.

    The handshake runs in the connection's own thread, with a timeout, so a peer that connects
    and says nothing cannot stall the accept loop."""

    tls_context = None

    def finish_request(self, request, client_address):
        ctx = self.tls_context
        if ctx is None:
            return super().finish_request(request, client_address)
        try:
            request.settimeout(HANDSHAKE_TIMEOUT)
            conn = ctx.wrap_socket(request, server_side=True)
        except (ssl.SSLError, OSError) as e:
            # No or wrong client certificate, wrong CA, plain HTTP, a port scan: one line, no data.
            print(f"tls: handshake refused from {client_address[0]}: {type(e).__name__}",
                  file=sys.stderr, flush=True)
            return
        try:
            if peer_cn(conn.getpeercert()) != CLIENT_CN:
                print(f"tls: client certificate of {client_address[0]} is not {CLIENT_CN}",
                      file=sys.stderr, flush=True)
                return
            conn.settimeout(None)
            super().finish_request(conn, client_address)
        finally:
            try:
                conn.close()
            except OSError:
                pass
