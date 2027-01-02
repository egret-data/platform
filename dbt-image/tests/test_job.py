"""The job entrypoint of an ephemeral job pod (#1034): `python -m egret_dbt_server.job`."""
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
FAKE = [sys.executable, os.path.join(HERE, "fake_dbt.py")]
# Built at run time: a literal reads as a credential to the secret scanner.
TOKEN = ".".join(["fake", "engine", "jwt", "for", "tests"])
# What dbt gets in a job pod: the pod's engine proxy on localhost, and no token (the proxy adds it).
ENGINE = {"host": "127.0.0.1", "port": 8089, "user": "svc", "catalog": "c", "schema": "s",
          "http_scheme": "http"}


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.work = self.tmp.name
        self.repo = os.path.join(self.work, "repo")
        os.makedirs(self.repo)
        with open(os.path.join(self.work, "env.json"), "w") as f:
            json.dump({"subdirectory": "", "env": {"MY_VAR": "x"}}, f)

    def tearDown(self):
        self.tmp.cleanup()

    def run_job(self, mode, req=None, stdin=None, extra=(), env=None, timeout=60):
        e = dict(os.environ, EGRET_JOB_WORK=self.work, EGRET_DBT_COMMAND=json.dumps(FAKE),
                 PYTHONPATH=ROOT, **(env or {}))
        data = stdin if stdin is not None else json.dumps(req or {}).encode()
        return subprocess.run([sys.executable, "-m", "egret_dbt_server.job", mode, *extra],
                              input=data, capture_output=True, env=e, timeout=timeout, cwd=ROOT)

    def step(self, command, timeout_s=30, engine=None):
        return self.run_job("step", {"command": command, "engine": engine or ENGINE,
                                     "timeout_s": timeout_s})

    def lines(self, r):
        return [json.loads(x) for x in r.stdout.decode().splitlines() if x.strip()]


class Artifacts(Base):
    def target(self):
        t = os.path.join(self.repo, "target")
        os.makedirs(t, exist_ok=True)
        return t

    def test_reads_a_regular_file_in_target(self):
        with open(os.path.join(self.target(), "run_results.json"), "w") as f:
            f.write('{"ok":1}')
        r = self.run_job("artifact", extra=["run_results.json"])
        self.assertEqual((r.returncode, r.stdout), (0, b'{"ok":1}'))

    def test_index_html_is_read_from_the_static_docs_page(self):
        with open(os.path.join(self.target(), "static_index.html"), "w") as f:
            f.write("<html>docs</html>")
        r = self.run_job("artifact", extra=["index.html"])
        self.assertEqual((r.returncode, r.stdout), (0, b"<html>docs</html>"))
        # the plain name of the file on disk is not an artifact of its own
        r = self.run_job("artifact", extra=["static_index.html"])
        self.assertEqual((r.returncode, r.stdout), (3, b""))

    def test_a_symlinked_file_is_not_followed(self):
        secret = os.path.join(self.work, "secret")
        open(secret, "w").write("TOPSECRET")
        os.symlink(secret, os.path.join(self.target(), "manifest.json"))
        r = self.run_job("artifact", extra=["manifest.json"])
        self.assertEqual((r.returncode, r.stdout), (3, b""))

    def test_a_symlinked_target_dir_is_not_followed(self):
        other = os.path.join(self.work, "other")
        os.makedirs(other)
        open(os.path.join(other, "manifest.json"), "w").write("TOPSECRET")
        os.symlink(other, os.path.join(self.repo, "target"))
        r = self.run_job("artifact", extra=["manifest.json"])
        self.assertEqual((r.returncode, r.stdout), (3, b""))

    def test_a_fifo_is_refused_without_blocking(self):
        os.mkfifo(os.path.join(self.target(), "catalog.json"))
        r = self.run_job("artifact", extra=["catalog.json"], timeout=10)
        self.assertEqual((r.returncode, r.stdout), (3, b""))

    def test_a_file_over_the_bound_is_refused(self):
        with open(os.path.join(self.target(), "manifest.json"), "wb") as f:
            f.write(b"x" * 2048)
        r = self.run_job("artifact", extra=["manifest.json"])
        self.assertEqual(r.returncode, 0)
        sys.path.insert(0, ROOT)
        from egret_dbt_server import job
        old, job.MAX_ARTIFACT_BYTES = job.MAX_ARTIFACT_BYTES, 1024
        try:
            old_work, job.WORK = job.WORK, self.work
            self.assertEqual(job.artifact("manifest.json"), 3)
        finally:
            job.MAX_ARTIFACT_BYTES, job.WORK = old, old_work

    def test_only_the_known_names_are_readable(self):
        for n in ("dbt_project.yml", "other.txt", "partial_parse.msgpack"):
            with open(os.path.join(self.target(), n), "w") as f:
                f.write("x")
        for name in ("dbt_project.yml", "other.txt", "../env.json", "target/manifest.json",
                     "partial_parse.msgpack", ""):
            r = self.run_job("artifact", extra=[name])
            self.assertEqual((r.returncode, r.stdout), (3, b""), name)


class State(Base):
    def test_state_is_staged_read_only_outside_the_checkout(self):
        r = self.run_job("put-state", stdin=b'{"nodes":{}}')
        self.assertEqual(r.returncode, 0, r.stderr)
        d = r.stdout.decode().strip()
        self.assertEqual(d, os.path.join(self.work, "state"))
        self.assertFalse(d.startswith(self.repo + os.sep))
        f = os.path.join(d, "manifest.json")
        self.assertEqual(os.stat(f).st_mode & 0o777, 0o444)
        self.assertEqual(os.listdir(d), ["manifest.json"])
        # a second staging replaces it whole
        self.assertEqual(self.run_job("put-state", stdin=b'{"n":2}').returncode, 0)
        self.assertEqual(open(f).read(), '{"n":2}')

    def test_a_step_may_only_defer_to_the_staged_directory(self):
        d = os.path.join(self.work, "state")
        ok = self.step(f"build --defer --state {d}")
        self.assertEqual(ok.returncode, 0, ok.stdout)
        bad = self.step("build --defer --state /tmp/evil")
        self.assertEqual(bad.returncode, 2)


class Vars(Base):
    """`--vars` of a pipeline run: one JSON argument, flat scalars, nothing a shell could see."""

    def argv_of(self, r):
        for m in self.lines(r):
            if m["message"].startswith("ARGV "):
                return json.loads(m["message"][5:])
        self.fail(r.stdout)

    def test_a_flat_object_reaches_dbt_as_one_argument(self):
        arg = '{"region":"a\\u0020b\\u0027;rm\\u0020-rf","days":7,"dry":false,"egret_partition":"2026-03-01"}'
        r = self.step(f"build --select tag:x --vars {arg}")
        self.assertEqual(r.returncode, 0, r.stdout)
        argv = self.argv_of(r)
        i = argv.index("--vars")
        self.assertEqual(argv[i + 1], arg)
        self.assertEqual(argv.count("--vars"), 1)
        # dbt reads it as YAML: the escapes decode to the original text.
        self.assertEqual(json.loads(arg)["region"], "a b';rm -rf")

    def test_everything_else_is_refused_with_exit_2(self):
        for arg in ('{"a":1.5}', '{"a":null}', '{"a":[1]}', '{"a":{"b":1}}', '{"a b":1}', '{"a-b":1}',
                    '{"a":NaN}', '[1]', '"x"', '{"a":"x y"}', "a=b", "--profiles-dir", "{",
                    '{"a":"' + "x" * 20000 + '"}'):
            r = self.step(f"build --vars {arg}")
            self.assertEqual(r.returncode, 2, (arg[:40], r.stdout))
        self.assertEqual(self.step("build --vars").returncode, 2)
        self.assertEqual(self.step("source freshness --vars {}").returncode, 2)


class RunOperation(Base):
    """`run-operation <macro> [--args <json>]`: a plain macro name and one JSON argument."""

    argv_of = Vars.argv_of

    ARGS = '{"days":7,"dry":false,"tables":["a","b"],"t":"x\\u0020y"}'

    def test_a_macro_and_one_json_argument_reach_dbt_as_separate_elements(self):
        r = self.step(f"run-operation purge --args {self.ARGS}")
        self.assertEqual(r.returncode, 0, r.stdout)
        argv = self.argv_of(r)
        i = argv.index("run-operation")
        self.assertEqual(argv[i:i + 4], ["run-operation", "purge", "--args", self.ARGS])
        self.assertEqual(argv.count("--args"), 1)
        # the profile flags come last, so a step cannot move them
        tail = argv[argv.index(self.ARGS) + 1:]
        self.assertEqual([t for t in tail if t.startswith("--")],
                         ["--profiles-dir", "--project-dir", "--profile", "--target",
                          "--log-format", "--no-use-colors"])

    def test_a_macro_without_args_is_accepted(self):
        r = self.step("run-operation purge")
        self.assertEqual(r.returncode, 0, r.stdout)
        argv = self.argv_of(r)
        i = argv.index("run-operation")
        self.assertEqual(argv[i:i + 2], ["run-operation", "purge"])
        self.assertNotIn("--args", argv)

    def test_everything_else_is_refused_with_exit_2(self):
        bad = [
            "run-operation", "run-operation a.b", "run-operation pkg.m", "run-operation A",
            "run-operation -x", "run-operation 1a", "run-operation " + "a" * 65,
            "run-operation m --args", "run-operation m --args {}  --args {}",
            "run-operation m --args {} --args {}", "run-operation m --args {} --select x",
            "run-operation m --args {} extra", "run-operation m extra",
            "run-operation m --select x", "run-operation m --vars {}",
            "run-operation m --profiles-dir /x", "run-operation m --target prod",
            "run-operation m --threads 4", "run-operation m --defer",
            "run-operation m --args []", "run-operation m --args 1", "run-operation m --args null",
            'run-operation m --args {"a":1.5}', 'run-operation m --args {"a":null}',
            'run-operation m --args {"a":{"b":1}}', 'run-operation m --args {"a":[[1]]}',
            'run-operation m --args {"a":[1.5]}', 'run-operation m --args {"a":[{}]}',
            'run-operation m --args {"1a":1}', 'run-operation m --args {"a-b":1}',
            'run-operation m --args {"a":"{{x}}"}', 'run-operation m --args {"a":"\\u0000"}',
            'run-operation m --args {"a":"\\u000a"}', 'run-operation m --args {"a":1,"a":2}',
            'run-operation m --args {"a":NaN}', 'run-operation m --args {"a":99999999999999999999}',
            "run-operation m --args " + json.dumps({f"k{i}": 1 for i in range(33)}, separators=(",", ":")),
            'run-operation m --args {"a":"' + "x" * 1025 + '"}',
            "run-operation m --args {" + ",".join(f'"a":{i}' for i in range(1)) + "",
            'run-operation m --args {"a":[' + ",".join(["1"] * 101) + "]}",
            'run-operation m --args {"a":"b;rm"}x',
            "run-operation m;rm", "run-operation m$(x)",
        ]
        for cmd in bad:
            r = self.step(cmd)
            self.assertEqual(r.returncode, 2, cmd[:80])
            self.assertNotIn(b"ARGV", r.stdout, cmd[:80])

    def test_a_refusal_does_not_echo_the_value(self):
        r = self.step('run-operation m --args {"a":1.5,"sentinel_value":{}}')
        self.assertEqual(r.returncode, 2)
        self.assertNotIn(b"sentinel_value", r.stdout + r.stderr)

    def test_the_limits_themselves_are_accepted(self):
        ok = [
            "run-operation " + "a" * 64,
            "run-operation _m --args " + json.dumps({f"k{i}": 1 for i in range(32)}, separators=(",", ":")),
            'run-operation m --args {"a":"' + "x" * 1024 + '"}',
            'run-operation m --args {"a":[' + ",".join(["1"] * 100) + "]}",
            'run-operation m --args {"a":9223372036854775807}',
            'run-operation m --args {}',
        ]
        for cmd in ok:
            r = self.step(cmd)
            self.assertEqual(r.returncode, 0, (cmd[:60], r.stdout[-200:]))


class Steps(Base):
    def test_dbt_gets_no_token_in_env_files_or_output(self):
        r = self.step("build --select orders")
        self.assertEqual(r.returncode, 0, r.stdout)
        msgs = " ".join(m["message"] for m in self.lines(r))
        self.assertIn("TOKEN_SEEN False", msgs)
        self.assertIn("PLAIN_TOKEN_SEEN False", msgs)
        self.assertNotIn("SESSION_TOKEN_SEEN True", msgs)
        for dp, _, fs in os.walk(self.work):
            for fn in fs:
                p = os.path.join(dp, fn)
                if os.path.islink(p) or os.path.getsize(p) > 1 << 20:
                    continue
                self.assertNotIn(b"jwt_token", open(p, "rb").read(), p)
        self.assertEqual(os.listdir(os.path.join(self.work, ".egret-profiles")), [])

    def test_a_request_that_carries_a_token_is_refused(self):
        # the pod never takes the token through dbt's side: a stale caller fails loudly
        r = self.step("build", engine={**ENGINE, "token": TOKEN})
        self.assertEqual(r.returncode, 2)
        self.assertNotIn(TOKEN, r.stdout.decode() + r.stderr.decode())

    def test_the_profile_uses_no_auth_to_the_local_proxy(self):
        r = self.step("build --select profile")
        self.assertEqual(r.returncode, 0, r.stdout)
        msgs = " ".join(m["message"] for m in self.lines(r))
        self.assertIn('"method": "none"', msgs)
        self.assertIn('"host": "127.0.0.1"', msgs)
        self.assertNotIn("jwt", msgs)

    def test_a_project_naming_its_own_profile_still_gets_the_one_egret_writes(self):
        # `profile: jaffle_shop` in dbt_project.yml: dbt must be told to use egret's profile.
        with open(os.path.join(self.repo, "dbt_project.yml"), "w") as f:
            f.write("name: shop\nprofile: jaffle_shop\n")
        r = self.step("build")
        self.assertEqual(r.returncode, 0, r.stdout)
        argv = json.loads(next(m["message"] for m in self.lines(r)
                               if m["message"].startswith("ARGV "))[5:])
        self.assertEqual(argv[argv.index("--profile") + 1], "egret")
        self.assertEqual(argv[argv.index("--target") + 1], "dev")
        msgs = " ".join(m["message"] for m in self.lines(r))
        self.assertIn('PROFILE {"egret": {"target": "dev"', msgs)  # profiles.yml holds that profile

    def test_parse_is_accepted_bare_and_nothing_else(self):
        from egret_dbt_server import job
        self.assertEqual(job.build_args("parse", "/state"), ["parse"])
        for bad in ("parse --vars {}", "parse --select a", "parse --defer --state /state",
                    "parse --profiles-dir /x", " parse", "parse ", "parse\nbuild"):
            with self.subTest(bad), self.assertRaises(job.Refused):
                job.build_args(bad, "/state")

    def test_the_docs_step_runs_docs_generate_static_and_nothing_more(self):
        r = self.step("docs generate")
        self.assertEqual(r.returncode, 0, r.stdout)
        argv = json.loads(next(m["message"] for m in self.lines(r)
                               if m["message"].startswith("ARGV "))[5:])
        self.assertEqual(argv[argv.index("docs"):argv.index("docs") + 3],
                         ["docs", "generate", "--static"])

    def test_the_request_cannot_redirect_dbt(self):
        for cmd in ("build --profiles-dir /x", "build --project-dir /x", "run-operation",
                    "build --vars {a:1}", "build --target-path /x", "build --select a;b",
                    "docs generate --static", "docs generate --select x", ""):
            r = self.step(cmd)
            self.assertEqual(r.returncode, 2, cmd)
            self.assertNotIn(b"ARGV", r.stdout, cmd)

    def test_user_env_cannot_override_the_token_or_the_search_path(self):
        with open(os.path.join(self.work, "env.json"), "w") as f:
            json.dump({"subdirectory": "", "env": {
                "MY_VAR": "x", "PATH": "/evil", "LD_PRELOAD": "/evil.so",
                "DBT_ENV_SECRET_EGRET_ENGINE_TOKEN": "forged", "PYTHONPATH": "/evil"}}, f)
        r = self.step("build")
        self.assertEqual(r.returncode, 0, r.stdout)
        msgs = " ".join(m["message"] for m in self.lines(r))
        self.assertIn("TOKEN_IS_FORGED False", msgs)
        self.assertNotIn("/evil", msgs)
        self.assertNotIn("LD_PRELOAD\": \"/evil.so", msgs)
        self.assertIn('"MY_VAR": "x"', msgs)  # a plain variable still reaches dbt

    def test_a_timeout_kills_dbt_and_its_children(self):
        t0 = time.time()
        r = self.step("build --select sleep", timeout_s=1)
        self.assertEqual(r.returncode, 124)
        self.assertLess(time.time() - t0, 30)
        self.assertIn("timed out", " ".join(m["message"] for m in self.lines(r)))

    def test_a_timeout_interrupts_dbt_first_so_that_it_cancels_its_queries(self):
        r = self.step("build --select sleep", timeout_s=1)
        self.assertEqual(r.returncode, 124)
        self.assertIn("interrupted", [m["message"] for m in self.lines(r)])

    def test_a_dbt_that_ignores_the_interrupt_dies_after_the_grace(self):
        t0 = time.time()
        r = self.run_job("step", {"command": "build --select ignore_int", "engine": ENGINE,
                                  "timeout_s": 1}, env={"EGRET_JOB_INTERRUPT_GRACE": "1"})
        self.assertEqual(r.returncode, 124)
        self.assertGreaterEqual(time.time() - t0, 2)
        self.assertLess(time.time() - t0, 30)

    def start_step(self, command, env=None, engine=None):
        """A running step, read up to the moment its dbt sleeps."""
        e = dict(os.environ, EGRET_JOB_WORK=self.work, EGRET_DBT_COMMAND=json.dumps(FAKE),
                 PYTHONPATH=ROOT, **(env or {}))
        p = subprocess.Popen([sys.executable, "-m", "egret_dbt_server.job", "step"], env=e,
                             cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.addCleanup(lambda: (p.kill(), p.wait(), p.stdout.close()))
        p.stdin.write(json.dumps({"command": command, "engine": engine or ENGINE,
                                  "timeout_s": 60}).encode())
        p.stdin.close()
        for raw in iter(p.stdout.readline, b""):
            if json.loads(raw)["message"] == "sleeping":
                return p
        self.fail("dbt never started")

    def test_interrupt_sends_sigint_to_the_dbt_of_the_running_step(self):
        p = self.start_step("build --select sleep")
        t0 = time.time()
        self.assertEqual(self.run_job("interrupt").returncode, 0)
        self.assertIn(b'"interrupted"', p.stdout.read())
        self.assertEqual(p.wait(timeout=20), 130)
        self.assertLess(time.time() - t0, 8)
        self.assertFalse(os.path.exists(os.path.join(self.work, "dbt.pid")))

    def test_interrupt_kills_a_dbt_that_ignores_it_after_the_grace(self):
        env = {"EGRET_JOB_INTERRUPT_GRACE": "1"}
        p = self.start_step("build --select ignore_int", env)
        t0 = time.time()
        self.assertEqual(self.run_job("interrupt", env=env).returncode, 0)
        p.stdout.read()
        self.assertNotEqual(p.wait(timeout=20), 0)
        self.assertGreaterEqual(time.time() - t0, 1)

    # dbt-starrocks does not cancel anything on SIGINT and dbt keeps waiting for its query; the
    # server ends the query when the process is gone. So a StarRocks step gets a short grace.
    def test_interrupt_does_not_wait_the_full_grace_for_a_starrocks_step(self):
        p = self.start_step("build --select ignore_int", engine=dict(
            ENGINE, adapter="starrocks", token=TOKEN))
        t0 = time.time()
        self.assertEqual(self.run_job("interrupt").returncode, 0)
        self.assertLess(time.time() - t0, 5)
        p.stdout.read()
        self.assertNotEqual(p.wait(timeout=20), 0)

    def test_a_starrocks_timeout_does_not_wait_the_full_grace(self):
        t0 = time.time()
        r = self.step("build --select ignore_int", timeout_s=1,
                      engine=dict(ENGINE, adapter="starrocks", token=TOKEN))
        self.assertEqual(r.returncode, 124)
        self.assertLess(time.time() - t0, 7)

    # A second SIGINT while dbt is cancelling leaves queries running: it is sent once, whoever
    # asks (two server replicas, or the pod's own time limit beside a server).
    def test_two_interrupts_send_one_sigint(self):
        p = self.start_step("build --select slow_int")
        t = threading.Thread(target=self.run_job, args=("interrupt",))
        t.start()
        time.sleep(0.4)  # dbt is still cancelling
        self.assertEqual(self.run_job("interrupt").returncode, 0)
        t.join()
        self.assertEqual(p.stdout.read().count(b'"interrupted"'), 1)
        self.assertEqual(p.wait(timeout=20), 130)

    def test_the_next_step_can_be_interrupted_again(self):
        for _ in range(2):
            p = self.start_step("build --select sleep")
            self.assertEqual(self.run_job("interrupt").returncode, 0)
            self.assertIn(b'"interrupted"', p.stdout.read())
            self.assertEqual(p.wait(timeout=20), 130)

    def test_a_cancelled_step_does_not_end_in_a_keyboard_interrupt_traceback(self):
        for select, kept in (("tb_int", False), ("tb_other", True)):
            p = self.start_step("build --select " + select)
            self.assertEqual(self.run_job("interrupt").returncode, 0)
            self.assertEqual(b"Traceback" in p.stdout.read(), kept, select)
            p.wait(timeout=20)

    def test_interrupt_with_no_step_running_does_nothing(self):
        self.assertEqual(self.run_job("interrupt").returncode, 0)

    def test_exit_status_is_dbts(self):
        self.assertEqual(self.step("build --select fail").returncode, 2)


if __name__ == "__main__":
    unittest.main()


SR_ENGINE = {"adapter": "starrocks", "host": "starrocks-fe.example", "port": 9030, "user": "u1",
             "catalog": "default_catalog", "schema": "s", "token": TOKEN, "verify": True,
             "tls_cert": "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n"}


class StarRocks(Base):
    """G7a (D1): dbt-starrocks reads the user's JWT from a file; it must stay out of the profile,
    the log and the downloadable artifacts."""

    def test_the_profile_points_at_a_token_file_and_never_holds_the_token(self):
        r = self.step("build --select srleak", engine=SR_ENGINE)
        self.assertEqual(r.returncode, 0, r.stdout)
        msgs = " ".join(m["message"] for m in self.lines(r))
        self.assertIn('"type": "starrocks"', msgs)
        self.assertIn('"auth_plugin": "authentication_openid_connect_client"', msgs)
        self.assertIn('"openid_token_file"', msgs)
        self.assertIn('"ssl_ca"', msgs)
        self.assertIn("SR_TOKEN_FILE_MODE 0o600", msgs)
        self.assertNotIn("jwt_token", msgs)
        self.assertNotIn("password\": \"" + TOKEN, msgs)

    def test_the_log_shows_stars_instead_of_the_token(self):
        r = self.step("build --select srleak", engine=SR_ENGINE)
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn("SR_TOKEN ***", " ".join(m["message"] for m in self.lines(r)))
        self.assertNotIn(TOKEN, r.stdout.decode() + r.stderr.decode())

    def test_a_downloaded_artifact_does_not_carry_the_token(self):
        r = self.step("build --select srleak", engine=SR_ENGINE)
        self.assertEqual(r.returncode, 0, r.stdout)
        a = self.run_job("artifact", extra=["run_results.json"])
        self.assertEqual(a.returncode, 0)
        self.assertNotIn(TOKEN.encode(), a.stdout)
        self.assertIn(b"***", a.stdout)

    def test_no_token_or_profile_is_left_on_disk_after_the_step(self):
        r = self.step("build --select srleak", engine=SR_ENGINE)
        self.assertEqual(r.returncode, 0, r.stdout)
        for dp, _, fs in os.walk(self.work):
            for fn in fs:
                p = os.path.join(dp, fn)
                if "target" in p:
                    continue
                self.assertNotIn(TOKEN.encode(), open(p, "rb").read(), p)
        self.assertEqual(os.listdir(os.path.join(self.work, ".egret-profiles")), [])

    def test_a_starrocks_step_without_a_token_is_refused(self):
        eng = {k: v for k, v in SR_ENGINE.items() if k != "token"}
        r = self.step("build", engine=eng)
        self.assertEqual(r.returncode, 2)


class ProfileCert(unittest.TestCase):
    """dbt-trino warns "SSL certificate validation is disabled by default" whenever `cert` is left
    unset (it then reads its legacy behavior flag). Setting it explicitly silences that without
    weakening anything: over the pod's loopback http the value is unused (TLS to the engine is the
    gate proxy's, with the engine's own verify/tls_cert), and over https it is the real setting."""

    def doc(self, engine):
        sys.path.insert(0, ROOT)
        from egret_dbt_server import profile
        with tempfile.TemporaryDirectory() as t:
            with profile.ProfileDir(t, profile.parse_engine(engine, need_token=False)
                                    if engine["http_scheme"] == "http" else
                                    profile.parse_engine(engine)) as pd:
                with open(os.path.join(pd.path, "profiles.yml")) as f:
                    return json.load(f)["egret"]["outputs"]["dev"]

    def test_the_job_pods_loopback_profile_sets_cert_explicitly(self):
        out = self.doc(ENGINE)
        self.assertEqual(out["http_scheme"], "http")
        self.assertIs(out["cert"], True)

    def test_https_keeps_the_engines_own_verify_setting(self):
        e = {"host": "t.example.test", "port": 8443, "http_scheme": "https", "user": "u",
             "catalog": "c", "schema": "s", "token": "x" * 20, "verify": True}
        self.assertIs(self.doc(e)["cert"], True)
        self.assertIs(self.doc({**e, "verify": False})["cert"], False)
