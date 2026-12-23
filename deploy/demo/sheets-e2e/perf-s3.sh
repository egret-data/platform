#!/usr/bin/env bash
# PERF ONLY. Measure Egret Sheets S3 (pivots and charts) on the 10M-row fixture of seed-10m-s3.sh
# through the API, as the demo admin, against spec §11 (R5 S3 Task L1).
#
# One round runs, in this order, each step timed from the request to the full JSON answer (202
# "building" answers are polled and counted in the time):
#   open                 POST tabs/t1/open (the data tab)
#   pivot_2r1c_month_2v  viz/run of a draft: rows region+category, column order_date by month,
#                        sum(amount) + count (the spec §11 case)
#   pivot_rerun_cache    the same draft again (served from the viz cache)
#   pivot_1dim           draft: rows region, sum(amount)
#   pivot_3metrics       draft: rows region, column order_date by month, sum(amount), count, avg(qty)
#   pivot_3metrics_distinct  the same with count distinct customer (100,000 values) instead of avg
#   chart                viz/run of chart tab t3 (on the pivot); when t3 answers 400 (bug A) the
#                        same bar chart on the data tab, t4, is measured instead and the report says so
#   drill                viz/drill of one pivot cell (east, cat01, Mar 2026)
#   drill_open           open of that drilled tab, saved as tab d1 (the save is not timed)
#   (one row is appended to the table, not timed, so the Refresh below pins a new snapshot)
#   refresh              POST tabs/t1/refresh
#   chart_after_refresh  the chart again under the new session (new pins: a cache miss)
#   pivot_after_refresh  the saved pivot again under the new session; its grand count must be the
#                        table's new row count
#   refresh_then_chart   refresh + chart_after_refresh (the spec §11 "chart redraw after Refresh")
# Every draft carries an always-true filter id < 10^12 + round, so no two rounds share a cache key:
# each run is a real field change that misses the 60 s viz cache.
#
# warm: 3 untimed rounds, then N timed rounds on a warm engine.
# cold: before each of N rounds the engine container is restarted (fresh JVM, empty Iceberg
#       metadata and file caches) and the round runs once it accepts queries. The egret server is
#       not restarted (other people use the demo image), so its own caches are not cold.
# Engine time per step = the summed elapsed time of the admin's Trino queries created and finished
# inside the step's window (from the engine's /v1/query history, fetched after each round).
#
# Writes the raw samples (JSONL) and a markdown summary to $PERF_OUT (default
# /tmp/egret-lead-share/r5-s3). Usage: deploy/demo/sheets-e2e/perf-s3.sh [warm|cold|both] [N]
. "$(dirname "$0")/lib-perf-s3.sh"

MODE="${1:-both}"; N="${2:-20}"
case "$MODE" in warm|cold|both) ;; *) die "mode must be warm, cold or both" ;; esac
[ -f "$PERF_FIXTURE" ] || die "no $PERF_FIXTURE: run seed-10m-s3.sh first"
PERF_OUT="${PERF_OUT:-/tmp/egret-lead-share/r5-s3}"; mkdir -p "$PERF_OUT"
load_delegator_password
ADMIN=$(admin_username)
container_up || die "$CONTAINER is not running: run seed-10m-s3.sh"

# Helpers the Python driver calls back into (bash keeps the secrets out of argv).
export PERF_MODE="$MODE" PERF_N="$N" PERF_OUT PERF_FIXTURE CONTAINER ADMIN BASE SHEETS_API PERF_FQ
export PERF_ADMIN_EMAIL="$EGRET_ADMIN_EMAIL" PERF_ADMIN_PASSWORD="$EGRET_ADMIN_PASSWORD"
export PERF_TRINO_PASSWORD="$TRINO_DELEGATOR_PASSWORD" PERF_DELEGATOR="$DELEGATOR"
python3 -I - <<'PY'
import datetime as dt, http.client, json, math, os, re, subprocess, sys, time, urllib.parse

env = os.environ
MODE, N, OUT = env["PERF_MODE"], int(env["PERF_N"]), env["PERF_OUT"]
fx = json.load(open(env["PERF_FIXTURE"]))
WB, CONTAINER, ADMIN, FQ = fx["workbook_id"], env["CONTAINER"], env["ADMIN"], env["PERF_FQ"]
SHEETS = env["SHEETS_API"]; TABS = f"{SHEETS}/{WB}/tabs"
url = urllib.parse.urlsplit(env["BASE"])
stamp = dt.datetime.now().strftime("%Y%m%d-%H%M%S")
RAW = os.path.join(OUT, f"l1-perf-raw-{stamp}.jsonl"); SUMMARY = os.path.join(OUT, f"l1-perf-summary-{stamp}.md")
def log(*a): print("→", *a, file=sys.stderr, flush=True)

# --- HTTP, one keep-alive connection like a browser tab -------------------------------------
class Api:
    def __init__(self):
        self.conn, self.cookies = None, {}
    def _c(self):
        if self.conn is None: self.conn = http.client.HTTPConnection(url.hostname, url.port or 80, timeout=300)
        return self.conn
    def raw(self, method, path, body=None, headers=None):
        h = {"content-type": "application/json", "X-Egret-CSRF": self.cookies.get("egret_csrf", ""),
             "cookie": "; ".join(f"{k}={v}" for k, v in self.cookies.items())}
        h.update(headers or {})
        data = None if body is None else json.dumps(body).encode()
        for attempt in (1, 2):
            try:
                c = self._c(); c.request(method, path, body=data, headers=h); r = c.getresponse()
                payload = r.read(); break
            except (http.client.HTTPException, OSError):
                self.conn = None
                if attempt == 2: raise
        for k, v in r.getheaders():
            if k.lower() == "set-cookie":
                name, _, rest = v.partition("="); self.cookies[name.strip()] = rest.split(";")[0]
        return r.status, dict((k.lower(), v) for k, v in r.getheaders()), payload
    def call(self, method, path, body=None, headers=None):
        """(status, json, seconds), polling 202 answers."""
        t0 = time.perf_counter()
        while True:
            s, h, p = self.raw(method, path, body, headers)
            if s != 202: break
            time.sleep(float(h.get("retry-after", "1")))
        try: j = json.loads(p or b"null")
        except ValueError: j = {"raw": p[:200].decode("utf-8", "replace")}
        return s, j, time.perf_counter() - t0

api = Api()
s, _, _ = api.call("POST", "/api/auth/login", {"email": env["PERF_ADMIN_EMAIL"], "password": env["PERF_ADMIN_PASSWORD"]})
assert s == 200, f"admin login {s}"

# --- the engine ------------------------------------------------------------------------------
def docker_exec(*cmd, input=None):
    return subprocess.run(["docker", "exec", "-e", "TP", CONTAINER, *cmd], input=input, capture_output=True,
                          text=True, env={**env, "TP": env["PERF_TRINO_PASSWORD"]})
def trino(sql):
    p = subprocess.run(["docker", "exec", "-e", "TRINO_PASSWORD", CONTAINER, "trino", "--server", "https://127.0.0.1:8443",
                        "--insecure", "--user", env["PERF_DELEGATOR"], "--password", "--session-user", ADMIN,
                        "--output-format", "TSV", "--execute", sql], capture_output=True, text=True,
                       stdin=subprocess.DEVNULL, env={**env, "TRINO_PASSWORD": env["PERF_TRINO_PASSWORD"]})
    if p.returncode: raise RuntimeError(p.stderr.strip()[-300:])
    return p.stdout.strip().strip('"')
def history():
    p = docker_exec("sh", "-c", f'curl -sk -u "{env["PERF_DELEGATOR"]}:$TP" -H "X-Trino-User: {ADMIN}" https://127.0.0.1:8443/v1/query')
    try: return json.loads(p.stdout)
    except ValueError: return []
UNITS = {"ns": 1e-9, "us": 1e-6, "ms": 1e-3, "s": 1, "m": 60, "h": 3600, "d": 86400}
def dur(s):
    m = re.fullmatch(r"([\d.]+)\s*([a-z]+)", s or ""); return float(m.group(1)) * UNITS[m.group(2)] if m else 0.0
def ts(s): return dt.datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()
def ready():
    p = docker_exec("curl", "-fsS", "http://127.0.0.1:8080/v1/info"); return '"starting":false' in p.stdout
def restart_engine():
    subprocess.run(["docker", "restart", CONTAINER], check=True, capture_output=True)
    for _ in range(120):
        if ready(): break
        time.sleep(1)
    else: raise SystemExit("engine did not come back")
    for _ in range(60):  # Ranger loads its policies after start: wait until the admin may list the schema
        try: trino(f"SHOW TABLES FROM {FQ.rsplit('.', 1)[0]}"); return
        except RuntimeError: time.sleep(2)
    raise SystemExit("engine never accepted the admin's queries")

# --- the workbook -------------------------------------------------------------------------
def doc():
    s, h, p = api.raw("GET", f"{SHEETS}/{WB}"); assert s == 200, s
    return json.loads(p), h.get("etag", "").removeprefix("W/")
wbj, _ = doc()
tabs = {t["key"]: t for t in wbj["doc"]["tabs"]}
PIVOT = tabs["t2"]["viz"]; CHART_PIVOT = tabs["t3"]["viz"]; CHART_DATA = tabs["t4"]["viz"]
def pivot_draft(rows, cols, metrics, units, rnd):
    spec = {"metrics": metrics, "dimensions": rows + cols, "columns": [], "filters": [], "orderby": [],
            "row_limit": 10000, "rollup_groups": [rows, cols] if cols else [rows], "temporal_units": units}
    settings = {"pivot.rows": rows, "pivot.cols": cols, "pivot.metrics": metrics,
                "pivot.showRowTotals": True, "pivot.showColTotals": True, "pivot.condense": True}
    return {"source": {"tab": "t1"}, "viz_type": "pivot_table",
            "params": {"version": 2, "spec": spec, "settings": settings}, "filters": [buster(rnd)]}
def buster(rnd): return {"column": "id", "op": "lt", "values": [str(10**12 + rnd)]}
def with_buster(viz, rnd): return {**viz, "filters": list(viz.get("filters") or []) + [buster(rnd)]}

state = {"chart_tab": None}
def chart_tab(session):
    """t3 (chart on the pivot) unless it answers 400 (bug A); then t4 (chart on the data tab)."""
    if state["chart_tab"] is None:
        s, j, _ = api.call("POST", f"{TABS}/t3/viz/run", {"session": session})
        state["chart_tab"] = "t3" if s == 200 else "t4"
        state["chart_t3_status"] = [s, j.get("error") if isinstance(j, dict) else None]
        log(f"chart on the pivot (t3): {s} {state['chart_t3_status'][1] or ''} -> measuring {state['chart_tab']}")
    return state["chart_tab"], (CHART_PIVOT if state["chart_tab"] == "t3" else CHART_DATA)

extra_rows = [int(trino(f"SELECT count(*) FROM {FQ}"))]
def append_row():
    n = extra_rows[0] + 1
    trino(f"INSERT INTO {FQ} VALUES ({10**9 + n}, 'east', 'cat01', DATE '2026-03-15', 'paid', DECIMAL '1.00', 1, 'perf-extra')")
    extra_rows[0] = n

# --- one round ----------------------------------------------------------------------------
def round_(mode, rnd, timed=True):
    samples = []
    def step(case, method, path, body=None, check=None):
        t0 = time.time(); s, j, secs = api.call(method, path, body); t1 = time.time()
        rec = {"mode": mode, "round": rnd, "case": case, "status": s, "ms": round(secs * 1000, 1), "t0": t0, "t1": t1}
        if s != 200: rec["error"] = (j or {}).get("error") if isinstance(j, dict) else str(j)[:200]
        if check and s == 200: rec.update(check(j))
        samples.append(rec); return s, j
    s, o = step("open", "POST", f"{TABS}/t1/open"); assert s == 200, o
    sess = o["session"]
    s11 = with_buster(PIVOT, rnd)
    step("pivot_2r1c_month_2v", "POST", f"{TABS}/t2/viz/run", {"session": sess, "draft": s11})
    step("pivot_rerun_cache", "POST", f"{TABS}/t2/viz/run", {"session": sess, "draft": s11})
    step("pivot_1dim", "POST", f"{TABS}/t2/viz/run",
         {"session": sess, "draft": pivot_draft(["region"], [], ["sum:amount"], {}, rnd)})
    step("pivot_3metrics", "POST", f"{TABS}/t2/viz/run", {"session": sess, "draft": pivot_draft(
        ["region"], ["order_date"], ["sum:amount", "count:*", "avg:qty"], {"order_date": "month"}, rnd)})
    step("pivot_3metrics_distinct", "POST", f"{TABS}/t2/viz/run", {"session": sess, "draft": pivot_draft(
        ["region"], ["order_date"], ["sum:amount", "count:*", "count_distinct:customer"], {"order_date": "month"}, rnd)})
    ct, cviz = chart_tab(sess)
    step("chart", "POST", f"{TABS}/{ct}/viz/run", {"session": sess, "draft": with_buster(cviz, rnd)})
    cell = {"region": "east", "category": "cat01", "order_date": "2026-03-01"}
    s, d = step("drill", "POST", f"{TABS}/t2/viz/drill", {"session": sess, "cell": cell})
    if s == 200:
        cur, etag = doc(); tab = {**d["tab"], "key": "d1"}
        cur["doc"]["tabs"] = [t for t in cur["doc"]["tabs"] if t["key"] != "d1"] + [tab]
        ps, _, _ = api.raw("PUT", f"{SHEETS}/{WB}", {"name": cur["name"], "doc": cur["doc"]}, {"If-Match": etag})
        assert ps == 200, f"save drilled tab: {ps}"
        step("drill_open", "POST", f"{TABS}/d1/open")
    append_row()
    want = extra_rows[0]
    def grand(j):
        cols = [c["name"] for c in j["columns"]]; gi = [i for i, c in enumerate(cols) if c.startswith("__grp")]
        ci = cols.index("count:*")
        g = [r[ci] for r in j["rows"] if all(r[i] == 1 for i in gi)]
        return {"grand_count": g[0] if g else None, "grand_ok": bool(g) and int(g[0]) == want}
    s, r = step("refresh", "POST", f"{TABS}/t1/refresh"); assert s == 200, r
    sess2 = r["session"]
    step("chart_after_refresh", "POST", f"{TABS}/{ct}/viz/run", {"session": sess2})
    step("pivot_after_refresh", "POST", f"{TABS}/t2/viz/run", {"session": sess2}, check=grand)
    by = {x["case"]: x for x in samples}
    if "refresh" in by and "chart_after_refresh" in by:
        a, b = by["refresh"], by["chart_after_refresh"]
        samples.append({"mode": mode, "round": rnd, "case": "refresh_then_chart", "status": max(a["status"], b["status"]),
                        "ms": round(a["ms"] + b["ms"], 1), "t0": a["t0"], "t1": b["t1"]})
    # engine time: the admin's queries created inside each step's window
    qs = [q for q in history() if q.get("session", {}).get("user") == ADMIN]
    for x in samples:
        # created and finished inside the step: background work the step only started (index
        # builds after an open or a refresh) is not part of its answer
        mine = [q for q in qs if q["queryStats"].get("endTime")
                and x["t0"] - 0.05 <= ts(q["queryStats"]["createTime"]) and ts(q["queryStats"]["endTime"]) <= x["t1"] + 0.05
                and "perf-extra" not in q["query"] and not q["query"].startswith("SHOW TABLES")]
        x["engine_sql"] = [re.sub(r"\s+", " ", q["query"])[:120] for q in mine]
        x["engine_queries"] = len(mine)
        x["engine_ms"] = round(sum(dur(q["queryStats"]["elapsedTime"]) for q in mine) * 1000, 1)
        x["engine_states"] = sorted({q["state"] for q in mine})
    return samples if timed else []

all_samples = []
with open(RAW, "a") as raw:
    def run(mode):
        if mode == "warm":
            for w in range(3): log(f"warm-up {w + 1}/3"); round_("warm", -1 - w, timed=False)
        for i in range(N):
            if mode == "cold": restart_engine()
            got = round_(mode, (1000 if mode == "cold" else 0) + i)
            for x in got: raw.write(json.dumps(x) + "\n")
            raw.flush(); all_samples.extend(got)
            log(f"{mode} {i + 1}/{N}: " + ", ".join(f"{x['case']}={x['ms']:.0f}" for x in got))
    for m in (["warm", "cold"] if MODE == "both" else [MODE]): run(m)

# --- summary ---------------------------------------------------------------------------------
def pct(v, p): v = sorted(v); return v[max(0, math.ceil(p / 100 * len(v)) - 1)]
TARGET = {"pivot_2r1c_month_2v": ("< 5 s warm p95", 5000), "pivot_rerun_cache": ("< 100 ms", 100),
          "refresh_then_chart": ("< 5 s", 5000)}
cases = list(dict.fromkeys(x["case"] for x in all_samples))
lines = [f"Chart measured on tab {state['chart_tab']}" + (f" (t3 answered {state.get('chart_t3_status')})" if state["chart_tab"] == "t4" else ""),
         f"Table rows at the end: {extra_rows[0]}", "",
         "| Case | Mode | n | p50 ms | p95 ms | max ms | engine p50 ms | engine p95 ms | queries/run | errors | §11 target | Pass |",
         "|---|---|---|---|---|---|---|---|---|---|---|---|"]
for m in ("warm", "cold"):
    for c in cases:
        xs = [x for x in all_samples if x["mode"] == m and x["case"] == c]
        if not xs: continue
        ok = [x for x in xs if x["status"] == 200]; ms = [x["ms"] for x in ok]; em = [x["engine_ms"] for x in ok]
        if not ok:
            errs = sorted({str(x.get("error"))[:90] for x in xs})
            lines.append(f"| {c} | {m} | {len(xs)} | — | — | — | — | — | — | {len(xs)} ({xs[0]['status']}: {'; '.join(errs)}) | {TARGET.get(c, ('—',))[0]} | **no** |")
            continue
        tgt, lim = TARGET.get(c, ("—", None)); p95 = pct(ms, 95)
        verdict = "—" if lim is None else ("yes" if p95 < lim and len(ok) == len(xs) else "**no**")
        if c == "pivot_2r1c_month_2v" and m == "cold": tgt, verdict = "(target is warm)", "—"
        qn = sorted(x["engine_queries"] for x in ok)[len(ok) // 2] if ok else 0
        lines.append(f"| {c} | {m} | {len(xs)} | {pct(ms, 50):.0f} | {p95:.0f} | {max(ms):.0f} | {pct(em, 50):.0f} | {pct(em, 95):.0f} | {qn} | {len(xs) - len(ok)} | {tgt} | {verdict} |")
gr = [x for x in all_samples if x["case"] == "pivot_after_refresh"]
lines += ["", f"pivot_after_refresh grand count = table rows after the append: {sum(1 for x in gr if x.get('grand_ok'))}/{len(gr)}",
          f"Raw samples: {RAW}"]
open(SUMMARY, "w").write("\n".join(lines) + "\n")
print("\n".join(lines))
PY
