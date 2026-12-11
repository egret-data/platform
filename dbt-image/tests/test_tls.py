"""mTLS on the session server and the git sidecar (#961): who gets past the handshake."""
import json
import os
import shutil
import ssl
import subprocess
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

from egret_dbt_server import gitd, server, tls

TOKEN = "t" * 32
GIT_TOKEN = "g" * 32


def openssl(*args, cwd):
    subprocess.run(["openssl", *args], cwd=cwd, check=True, capture_output=True)


def make_ca(d, name):
    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
            "-keyout", f"{name}.key", "-out", f"{name}.crt", "-subj", f"/CN={name}", "-days", "2",
            cwd=d)


def issue(d, ca, name, cn, san=None, eku="serverAuth"):
    openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
            "-keyout", f"{name}.key", "-out", f"{name}.csr", "-subj", f"/CN={cn}", cwd=d)
    ext = f"extendedKeyUsage={eku}\n" + (f"subjectAltName={san}\n" if san else "")
    with open(os.path.join(d, f"{name}.ext"), "w") as f:
        f.write(ext)
    openssl("x509", "-req", "-in", f"{name}.csr", "-CA", f"{ca}.crt", "-CAkey", f"{ca}.key",
            "-CAcreateserial", "-out", f"{name}.crt", "-days", "2", "-extfile", f"{name}.ext", cwd=d)


@unittest.skipUnless(shutil.which("openssl"), "needs the openssl CLI to mint test certificates")
class Mtls(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.d = tempfile.mkdtemp()
        make_ca(cls.d, "ca")
        make_ca(cls.d, "other")
        issue(cls.d, "ca", "server", "dbt-s-x.egret.internal",
              san="DNS:localhost,IP:127.0.0.1")
        issue(cls.d, "ca", "client", "egret-control", eku="clientAuth")
        issue(cls.d, "ca", "wrongcn", "somebody-else", eku="clientAuth")
        issue(cls.d, "other", "foreign", "egret-control", eku="clientAuth")
        # What the launcher mounts: tls.crt, tls.key, ca.crt.
        cls.mount = os.path.join(cls.d, "mount")
        os.makedirs(cls.mount)
        for src, dst in (("server.crt", "tls.crt"), ("server.key", "tls.key"), ("ca.crt", "ca.crt")):
            shutil.copy(os.path.join(cls.d, src), os.path.join(cls.mount, dst))

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.d, ignore_errors=True)

    def start(self, srv):
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        self.addCleanup(srv.server_close)
        self.addCleanup(srv.shutdown)
        return srv.server_address[1]

    def server_port(self):
        ws = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, ws, True)
        return self.start(server.serve("127.0.0.1", 0, ws, TOKEN, tls=tls.server_context(self.mount)))

    def gitd_port(self):
        ws = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, ws, True)
        sock = os.path.join(tempfile.mkdtemp(prefix="gd"), "g.sock")
        t, u, _ = gitd.serve(ws, GIT_TOKEN, 0, sock, "127.0.0.1", tls=tls.server_context(self.mount))
        self.start(u)
        return self.start(t)

    def get(self, port, path, client=None, token=TOKEN, trust="ca.crt"):
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        ctx.load_verify_locations(cafile=os.path.join(self.d, trust))
        if client:
            ctx.load_cert_chain(os.path.join(self.d, client + ".crt"), os.path.join(self.d, client + ".key"))
        req = urllib.request.Request(f"https://localhost:{port}{path}")
        if token:
            req.add_header("Authorization", f"Bearer {token}")
        try:
            with urllib.request.urlopen(req, context=ctx, timeout=5) as r:
                return r.status, json.loads(r.read() or b"null")
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read() or b"null")

    def refused(self, port, **kw):
        # The failure is the handshake (an alert or a closed socket), never an HTTP answer.
        with self.assertRaises((urllib.error.URLError, ssl.SSLError, ConnectionError, OSError)):
            self.get(port, "/healthz", **kw)

    def test_a_client_with_the_egret_certificate_gets_through_on_both_listeners(self):
        s, b = self.get(self.server_port(), "/healthz", client="client")
        self.assertEqual(s, 200, b)
        s, b = self.get(self.gitd_port(), "/healthz", client="client", token=GIT_TOKEN)
        self.assertEqual(s, 200, b)

    def test_the_bearer_is_still_required_behind_the_handshake(self):
        port = self.server_port()
        self.assertEqual(self.get(port, "/fs/list", client="client", token=None)[0], 401)

    def test_a_client_without_a_certificate_is_refused_at_the_handshake(self):
        self.refused(self.server_port())
        self.refused(self.gitd_port(), token=GIT_TOKEN)

    def test_a_certificate_from_another_ca_is_refused(self):
        self.refused(self.server_port(), client="foreign")
        self.refused(self.gitd_port(), client="foreign", token=GIT_TOKEN)

    def test_a_certificate_with_another_common_name_is_refused(self):
        self.refused(self.server_port(), client="wrongcn")
        self.refused(self.gitd_port(), client="wrongcn", token=GIT_TOKEN)

    def test_plain_http_to_the_tls_port_gets_no_answer(self):
        port = self.server_port()
        with self.assertRaises((urllib.error.URLError, ConnectionError, OSError)):
            urllib.request.urlopen(f"http://127.0.0.1:{port}/healthz", timeout=5)

    def test_a_peer_that_never_handshakes_does_not_block_the_next_connection(self):
        import socket

        port = self.server_port()
        idle = socket.create_connection(("127.0.0.1", port))
        self.addCleanup(idle.close)
        self.assertEqual(self.get(port, "/healthz", client="client")[0], 200)

    def test_tls_before_1_2_is_not_offered(self):
        ctx = tls.server_context(self.mount)
        self.assertGreaterEqual(ctx.minimum_version, ssl.TLSVersion.TLSv1_2)
        self.assertEqual(ctx.verify_mode, ssl.CERT_REQUIRED)

    def test_without_the_variable_the_listener_stays_plain(self):
        old = os.environ.pop("EGRET_DBT_TLS_DIR", None)
        self.addCleanup(lambda: old is None or os.environ.__setitem__("EGRET_DBT_TLS_DIR", old))
        self.assertIsNone(tls.context_from_env())
        ws = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, ws, True)
        port = self.start(server.serve("127.0.0.1", 0, ws, TOKEN))
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/healthz", timeout=5) as r:
            self.assertEqual(r.status, 200)

    def test_a_configured_directory_with_missing_files_fails_loudly(self):
        empty = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, empty, True)
        os.environ["EGRET_DBT_TLS_DIR"] = empty
        self.addCleanup(os.environ.pop, "EGRET_DBT_TLS_DIR", None)
        with self.assertRaises(OSError):
            tls.context_from_env()


if __name__ == "__main__":
    unittest.main()
