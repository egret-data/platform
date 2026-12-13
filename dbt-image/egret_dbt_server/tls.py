"""mTLS for the two TCP listeners egret drives (the session server and the git sidecar, #961).

Off unless `EGRET_DBT_TLS_CERT`, `EGRET_DBT_TLS_KEY` and `EGRET_DBT_TLS_CA` are all set (paths of PEM
files). With them, every TCP connection needs TLS 1.3 and a client certificate signed by that CA
with the clientAuth usage; egret's own certificate is the only such one a pod ever sees (the
pod's server certificate carries serverAuth only, so a pod cannot pass as egret to another pod).
The bearer token is still required on top.

The handshake runs in the connection's own thread, not in `accept`, so a client that stalls in the
handshake cannot hold up the listener.
"""

import os
import ssl
import sys

HANDSHAKE_TIMEOUT = 10

_ENV = ("EGRET_DBT_TLS_CERT", "EGRET_DBT_TLS_KEY", "EGRET_DBT_TLS_CA")


class TlsConfigError(Exception):
    pass


def context_from_env(environ=None):
    """The server context from the environment, or None when TLS is off. Raises TlsConfigError
    for a half-set configuration or an unreadable file: starting in plain HTTP then would be
    a silent downgrade."""
    env = os.environ if environ is None else environ
    vals = [env.get(k, "") for k in _ENV]
    if not any(vals):
        return None
    if not all(vals):
        raise TlsConfigError(
            "EGRET_DBT_TLS_CERT, EGRET_DBT_TLS_KEY and EGRET_DBT_TLS_CA must be set together"
        )
    return server_context(*vals)


def server_context(cert, key, ca):
    try:
        ctx = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH, cafile=ca)
        ctx.load_cert_chain(cert, key)
    except (OSError, ssl.SSLError) as e:
        raise TlsConfigError(f"cannot load the TLS files: {e}") from None
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    ctx.verify_mode = ssl.CERT_REQUIRED
    return ctx


class TLSMixin:
    """Put before the server class: `class S(TLSMixin, ThreadingHTTPServer)`, then set `.tls_ctx`."""

    tls_ctx = None

    def get_request(self):
        sock, addr = super().get_request()
        if self.tls_ctx is not None:
            sock = self.tls_ctx.wrap_socket(
                sock, server_side=True, do_handshake_on_connect=False
            )
        return sock, addr

    def finish_request(self, request, client_address):
        if self.tls_ctx is not None:
            request.settimeout(HANDSHAKE_TIMEOUT)
            request.do_handshake()
            request.settimeout(None)
        super().finish_request(request, client_address)

    def handle_error(self, request, client_address):
        exc = sys.exc_info()[1]
        if isinstance(exc, (ssl.SSLError, ConnectionError, TimeoutError)):
            # A client without a valid certificate, or one that went away: not a server fault.
            print(f"tls: refused a connection: {exc.__class__.__name__}", file=sys.stderr)
            return
        super().handle_error(request, client_address)
