"""mTLS (#961): a real server on a loopback port, real certificates made with the openssl CLI."""
import http.client
import os
import shutil
import socket
import ssl
import subprocess
import tempfile
import threading
import unittest

# Same module-level settings as test_server: whichever file is imported first must not change them.
os.environ["EGRET_DBT_GIT_PROTOCOLS"] = "file:https:ssh"
os.environ["EGRET_DBT_OVERRIDES"] = os.path.join(
    os.path.dirname(__file__), "..", "packages", "egret_overrides"
)

from egret_dbt_server import gitd, probe, tls  # noqa: E402
from egret_dbt_server.server import serve  # noqa: E402

TOKEN = "t" * 32
HOST = "dbt-s-1.dbt.egret.internal"


def openssl(*args, cwd):
    subprocess.run(["openssl", *args], cwd=cwd, check=True, capture_output=True)


def make_ca(d, name):
    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
            "-keyout", f"{name}.key", "-out", f"{name}.pem", "-subj", f"/CN={name}", "-days", "2",
            "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign", cwd=d)


def make_leaf(d, ca, name, usage, san=None, days="2"):
    """A certificate signed by `ca` with one extended key usage ('serverAuth' or 'clientAuth')."""
    openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
            "-keyout", f"{name}.key", "-out", f"{name}.csr", "-subj", f"/CN={name}", cwd=d)
    ext = f"extendedKeyUsage={usage}\nbasicConstraints=CA:FALSE\n"
    if san:
        ext += f"subjectAltName=DNS:{san}\n"
    with open(os.path.join(d, f"{name}.ext"), "w") as f:
        f.write(ext)
    openssl("x509", "-req", "-in", f"{name}.csr", "-CA", f"{ca}.pem", "-CAkey", f"{ca}.key",
            "-CAcreateserial", "-out", f"{name}.pem", "-days", days, "-extfile", f"{name}.ext", cwd=d)


@unittest.skipUnless(shutil.which("openssl"), "needs the openssl CLI")
class TlsTest(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.d, True)
        for ca in ("ca", "other"):
            make_ca(self.d, ca)
        make_leaf(self.d, "ca", "pod", "serverAuth", san=HOST)
        make_leaf(self.d, "ca", "egret", "clientAuth")
        make_leaf(self.d, "other", "stranger", "clientAuth")
        self.ws = os.path.join(self.d, "ws")
        os.mkdir(self.ws)
        ctx = tls.server_context(self.p("pod.pem"), self.p("pod.key"), self.p("ca.pem"))
        self.srv = serve("127.0.0.1", 0, self.ws, TOKEN, ctx)
        self.port = self.srv.server_address[1]
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.addCleanup(self._stop)

    def _stop(self):
        self.srv.shutdown()
        self.srv.server_close()

    def p(self, name):
        return os.path.join(self.d, name)

    def client_ctx(self, identity="egret", ca="ca.pem"):
        ctx = ssl.create_default_context(cafile=self.p(ca))
        ctx.minimum_version = ssl.TLSVersion.TLSv1_3
        if identity:
            ctx.load_cert_chain(self.p(f"{identity}.pem"), self.p(f"{identity}.key"))
        return ctx

    def get(self, path, ctx, token=None):
        c = http.client.HTTPSConnection("127.0.0.1", self.port, context=ctx, timeout=5)
        # The certificate names the session, not 127.0.0.1: pin the name like egret does.
        c.sock = ctx.wrap_socket(socket.create_connection(("127.0.0.1", self.port), 5),
                                 server_hostname=HOST)
        h = {"Authorization": f"Bearer {token}"} if token else {}
        c.request("GET", path, headers=h)
        r = c.getresponse()
        r.read()
        c.close()
        return r.status

    def test_a_client_with_the_right_certificate_gets_through(self):
        self.assertEqual(self.get("/healthz", self.client_ctx()), 200)

    def test_the_bearer_is_still_required(self):
        ctx = self.client_ctx()
        self.assertEqual(self.get("/files", ctx, token="w" * 32), 401)
        self.assertEqual(self.get("/files", ctx), 401)

    def test_no_client_certificate_is_refused(self):
        with self.assertRaises((ssl.SSLError, ConnectionError)):
            self.get("/healthz", self.client_ctx(identity=None))

    def test_a_client_certificate_from_another_ca_is_refused(self):
        with self.assertRaises((ssl.SSLError, ConnectionError)):
            self.get("/healthz", self.client_ctx(identity="stranger"))

    def test_a_pods_own_certificate_cannot_pass_as_egret(self):
        # serverAuth only: another pod of the same CA must not be accepted as a client.
        with self.assertRaises((ssl.SSLError, ConnectionError)):
            self.get("/healthz", self.client_ctx(identity="pod"))

    def test_the_server_certificate_is_checked_by_the_client(self):
        with self.assertRaises(ssl.SSLError):
            self.get("/healthz", self.client_ctx(ca="other.pem"))

    def test_plain_http_is_not_answered(self):
        s = socket.create_connection(("127.0.0.1", self.port), 5)
        s.sendall(b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n")
        s.settimeout(5)
        try:
            data = s.recv(100)
        except OSError:
            data = b""
        s.close()
        self.assertNotIn(b"200", data)

    def test_a_stalled_handshake_does_not_block_other_clients(self):
        stall = socket.create_connection(("127.0.0.1", self.port), 5)
        try:
            self.assertEqual(self.get("/healthz", self.client_ctx()), 200)
        finally:
            stall.close()

    def test_the_probe_is_ready_without_a_client_certificate(self):
        self.assertTrue(probe.probe(self.port, self.p("ca.pem")))

    def test_the_probe_fails_on_a_closed_port(self):
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        with self.assertRaises(OSError):
            probe.probe(port, self.p("ca.pem"))

    def test_the_probe_fails_when_the_pod_certificate_is_not_from_its_ca(self):
        with self.assertRaises(ssl.SSLError):
            probe.probe(self.port, self.p("other.pem"))

    def test_gitd_listener_uses_the_same_rules(self):
        sock = os.path.join(self.d, "g.sock")
        ctx = tls.server_context(self.p("pod.pem"), self.p("pod.key"), self.p("ca.pem"))
        tcp, unix, _ = gitd.serve(self.ws, TOKEN, 0, sock, "127.0.0.1", tls_ctx=ctx)
        threading.Thread(target=tcp.serve_forever, daemon=True).start()
        self.addCleanup(lambda: (tcp.shutdown(), tcp.server_close(), unix.server_close()))
        port = tcp.server_address[1]
        good = self.client_ctx()
        with good.wrap_socket(socket.create_connection(("127.0.0.1", port), 5),
                              server_hostname=HOST) as s:
            s.sendall(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            self.assertIn(b"200", s.recv(100))
        with self.assertRaises((ssl.SSLError, ConnectionError)):
            with self.client_ctx(identity=None).wrap_socket(
                socket.create_connection(("127.0.0.1", port), 5), server_hostname=HOST
            ) as s:
                s.sendall(b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n")
                s.recv(100)

    def test_a_half_set_configuration_is_an_error_not_plain_http(self):
        with self.assertRaises(tls.TlsConfigError):
            tls.context_from_env({"EGRET_DBT_TLS_CERT": self.p("pod.pem")})
        with self.assertRaises(tls.TlsConfigError):
            tls.context_from_env({
                "EGRET_DBT_TLS_CERT": self.p("nope.pem"),
                "EGRET_DBT_TLS_KEY": self.p("pod.key"),
                "EGRET_DBT_TLS_CA": self.p("ca.pem"),
            })
        self.assertIsNone(tls.context_from_env({}))


if __name__ == "__main__":
    unittest.main()
