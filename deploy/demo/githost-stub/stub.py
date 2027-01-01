#!/usr/bin/env python3
"""DEMO / TEST ONLY. A GitHub-compatible git host for the demo stack's dbt flows.

It serves, from one process (stdlib only, plus the `git` binary):
  * git smart HTTP (clone, fetch, push) through `git http-backend`, on http :8099 and https :8443;
  * the part of the GitHub REST API that egret's GitHub adapter calls (crates/egret-dbt/src/githost/github.rs):
    repo check, pull requests (create, get, patch, list), reviews, changed files, comparisons, file contents,
    merge (merge, squash, rebase when it fast-forwards), commit statuses, and the GraphQL draft toggle;
  * `/__stub/*` helpers for tests: state dump, submit a review as any login, sign and send a webhook.

Every credential is accepted (egret sends its token as a Bearer header or as Basic auth); there is no user
database. Never expose it to a network. State lives under $STUB_DATA (repos as bare git, `state.json`).
"""
import base64, hashlib, hmac, json, os, re, shutil, ssl, subprocess, threading, time, urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlparse

DATA = os.environ.get("STUB_DATA", "/data")
SEED = os.environ.get("STUB_SEED_DIR", "/seed")  # one folder per repo: <owner>__<name>/ holding the project files
BOT = os.environ.get("STUB_BOT_LOGIN", "egret-demo-bot")
PUBLIC = os.environ.get("STUB_PUBLIC_URL", "https://githost-stub:8443")
LOCK = threading.RLock()
STATE_FILE = os.path.join(DATA, "state.json")
STATE = {"prs": {}, "statuses": {}, "reviews": {}, "next": {}}


def load():
    if os.path.exists(STATE_FILE):
        STATE.update(json.load(open(STATE_FILE)))


def save():
    tmp = STATE_FILE + ".tmp"
    json.dump(STATE, open(tmp, "w"))
    os.replace(tmp, STATE_FILE)


def now():
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


def repo_dir(slug):
    return os.path.join(DATA, "repos", slug + ".git")


def git(slug, *args, check=True, inp=None):
    r = subprocess.run(["git", "-C", repo_dir(slug), *args], capture_output=True, input=inp, text=True)
    if check and r.returncode:
        raise RuntimeError(f"git {' '.join(args)}: {r.stderr.strip()}")
    return r


def sha_of(slug, ref):
    r = git(slug, "rev-parse", "--verify", "-q", f"{ref}^{{commit}}", check=False)
    return r.stdout.strip() or None


def seed_repos():
    """Create each seed repo once: a bare repo whose `main` holds the folder's files, plus the git-http switches."""
    if not os.path.isdir(SEED):
        return
    for name in sorted(os.listdir(SEED)):
        slug = name.replace("__", "/", 1)
        d = repo_dir(slug)
        if not os.path.isdir(d):
            os.makedirs(d)
            subprocess.run(["git", "init", "--bare", "-q", "-b", "main", d], check=True)
            work = d + ".seed"
            shutil.copytree(os.path.join(SEED, name), work)
            env = dict(os.environ, GIT_AUTHOR_NAME="Demo", GIT_AUTHOR_EMAIL="demo@egret.local",
                       GIT_COMMITTER_NAME="Demo", GIT_COMMITTER_EMAIL="demo@egret.local")
            for c in (["init", "-q", "-b", "main"], ["add", "-A"], ["commit", "-q", "-m", "Initial dbt project"],
                      ["push", "-q", d, "main"]):
                subprocess.run(["git", "-C", work, *c], check=True, env=env)
            shutil.rmtree(work)
        git(slug, "config", "http.receivepack", "true")
        git(slug, "config", "uploadpack.allowAnySHA1InWant", "true")
        git(slug, "config", "user.name", "Egret demo git host")
        git(slug, "config", "user.email", "githost@egret.local")


# ---- pull requests -------------------------------------------------------------------------------------------------

def pr_json(slug, n):
    p = STATE["prs"][slug][str(n)]
    head, base = sha_of(slug, p["head"]) or p["head_sha"], sha_of(slug, p["base"]) or p["base_sha"]
    merged = p["state"] == "merged"
    mergeable = None
    if p["state"] == "open":
        r = git(slug, "merge-tree", "--write-tree", base, head, check=False)
        mergeable = r.returncode == 0
    repo = {"full_name": slug}
    return {
        "number": int(n), "title": p["title"], "body": p["body"], "draft": p["draft"],
        "state": "open" if p["state"] == "open" else "closed", "merged": merged,
        "merged_at": p.get("merged_at"), "merge_commit_sha": p.get("merge_sha") if merged else None,
        "node_id": f"PR_{slug.replace('/', '_')}_{n}", "mergeable": mergeable,
        "html_url": f"{PUBLIC}/{slug}/pull/{n}", "user": {"login": p["author"]},
        "head": {"ref": p["head"], "sha": p.get("merge_head") if merged else head, "repo": repo},
        "base": {"ref": p["base"], "sha": base, "repo": repo},
    }


def create_pr(slug, b):
    head, base = str(b.get("head", "")).split(":")[-1], str(b.get("base", ""))
    if not sha_of(slug, head) or not sha_of(slug, base):
        return 422, {"message": "Validation Failed", "errors": [{"message": "head or base is not a branch"}]}
    if sha_of(slug, head) == sha_of(slug, base):
        return 422, {"message": "Validation Failed", "errors": [{"message": "No commits between base and head"}]}
    for n, p in STATE["prs"].get(slug, {}).items():
        if p["state"] == "open" and p["head"] == head and p["base"] == base:
            return 422, {"message": "Validation Failed", "errors": [{"message": "A pull request already exists"}]}
    n = STATE["next"].get(slug, 1)
    STATE["next"][slug] = n + 1
    STATE["prs"].setdefault(slug, {})[str(n)] = {
        "title": b.get("title", ""), "body": b.get("body"), "draft": bool(b.get("draft")), "state": "open",
        "head": head, "base": base, "head_sha": sha_of(slug, head), "base_sha": sha_of(slug, base), "author": BOT,
        "created_at": now()}
    save()
    return 201, pr_json(slug, n)


def commits_of(slug, n):
    p = STATE["prs"][slug][str(n)]
    merged = p["state"] == "merged"
    head = (p.get("merge_head") if merged else sha_of(slug, p["head"])) or p["head_sha"]
    # A merged base holds the head, so the commits are counted from where the base stood when the request was opened.
    base = p["base_sha"] if merged else sha_of(slug, p["base"]) or p["base_sha"]
    log = git(slug, "log", "--reverse", "--format=%H%x1f%an%x1f%cI%x1f%s", f"{base}..{head}").stdout.splitlines()
    out = []
    for line in log:
        sha, name, date, subject = line.split("\x1f", 3)
        out.append({"sha": sha, "author": None,
                    "commit": {"message": subject, "author": {"name": name}, "committer": {"date": date}}})
    return out


def diff_files(slug, old, new):
    out = []
    names = git(slug, "diff", "--name-status", "-M", old, new).stdout.splitlines()
    nums = {}
    for line in git(slug, "diff", "--numstat", "-M", old, new).stdout.splitlines():
        a, d, *f = line.split("\t")
        nums[f[-1]] = (0 if a == "-" else int(a), 0 if d == "-" else int(d))
    for line in names:
        parts = line.split("\t")
        code, path = parts[0], parts[-1]
        status = {"A": "added", "D": "removed", "R": "renamed"}.get(code[0], "modified")
        patch = git(slug, "diff", "-M", old, new, "--", path, check=False).stdout
        patch = patch.split("\n@@", 1)
        a, d = nums.get(path, (0, 0))
        out.append({"filename": path, "status": status, "additions": a, "deletions": d,
                    "patch": ("@@" + patch[1]) if len(patch) > 1 else None,
                    "previous_filename": parts[1] if code[0] == "R" else None,
                    "blob_url": f"{PUBLIC}/{slug}/blob/{new}/{path}"})
    return out


def files_of(slug, n):
    p = STATE["prs"][slug][str(n)]
    head, base = sha_of(slug, p["head"]), sha_of(slug, p["base"])
    mb = git(slug, "merge-base", base, head, check=False).stdout.strip() or base
    return diff_files(slug, mb, head)


def compare(slug, base, head):
    """GitHub's three-dot comparison: what `head` changed since it forked from `base`."""
    base, head = sha_of(slug, base), sha_of(slug, head)
    mb = git(slug, "merge-base", base, head, check=False).stdout.strip() if base and head else ""
    if not mb:
        return 404, {"message": "Not Found"}
    return 200, {"merge_base_commit": {"sha": mb}, "files": diff_files(slug, mb, head)}


def merge_pr(slug, n, b):
    p = STATE["prs"][slug][str(n)]
    if p["state"] != "open":
        return 405, {"message": "Pull Request is not mergeable"}
    head, base = sha_of(slug, p["head"]), sha_of(slug, p["base"])
    if b.get("sha") and b["sha"] != head:
        return 409, {"message": "Head branch was modified. Review and try the merge again."}
    method = b.get("merge_method", "merge")
    msg = (b.get("commit_title") or f"Merge pull request #{n}") + ("\n\n" + b["commit_message"] if b.get("commit_message") else "")
    if git(slug, "merge-base", "--is-ancestor", base, head, check=False).returncode == 0 and method == "rebase":
        new = head  # fast-forward: a rebase merge keeps the head commits
    else:
        r = git(slug, "merge-tree", "--write-tree", base, head, check=False)
        if r.returncode:
            return 405, {"message": "Pull Request is not mergeable"}  # GitHub answers 405 for a conflict; 409 is a stale sha
        if method == "rebase":
            return 405, {"message": "Rebase merge is only supported when the branch fast-forwards"}
        tree = r.stdout.split()[0]
        parents = ["-p", base] + (["-p", head] if method == "merge" else [])
        env = dict(os.environ, GIT_AUTHOR_NAME=BOT, GIT_AUTHOR_EMAIL="bot@egret.local",
                   GIT_COMMITTER_NAME=BOT, GIT_COMMITTER_EMAIL="bot@egret.local")
        c = subprocess.run(["git", "-C", repo_dir(slug), "commit-tree", tree, *parents, "-m", msg],
                           capture_output=True, text=True, env=env)
        if c.returncode:
            return 500, {"message": c.stderr.strip()}
        new = c.stdout.strip()
    git(slug, "update-ref", f"refs/heads/{p['base']}", new, base)
    p.update(state="merged", merge_sha=new, merged_at=now(), merge_head=head)
    save()
    return 200, {"sha": new, "merged": True, "message": "Pull Request successfully merged"}


def contents(slug, path, ref):
    sha = sha_of(slug, ref)
    if not sha:
        return 404, {"message": "Not Found"}
    r = subprocess.run(["git", "-C", repo_dir(slug), "show", f"{sha}:{path}"], capture_output=True)
    if r.returncode:
        return 404, {"message": "Not Found"}
    return 200, {"type": "file", "path": path, "size": len(r.stdout), "encoding": "base64",
                 "content": base64.encodebytes(r.stdout).decode()}


# ---- HTTP ----------------------------------------------------------------------------------------------------------

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "egret-githost-stub"

    def log_message(self, fmt, *a):
        print(f"{self.address_string()} {fmt % a}", flush=True)

    def body(self):
        if "chunked" in self.headers.get("Transfer-Encoding", ""):
            out = b""
            while True:
                n = int(self.rfile.readline().split(b";")[0].strip() or b"0", 16)
                if n == 0:
                    self.rfile.readline()
                    return out
                out += self.rfile.read(n)
                self.rfile.readline()
        return self.rfile.read(int(self.headers.get("Content-Length") or 0))

    def send_json(self, code, obj, extra=None):
        raw = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self): self.route()
    def do_POST(self): self.route()
    def do_PUT(self): self.route()
    def do_PATCH(self): self.route()

    def route(self):
        u = urlparse(self.path)
        path = u.path
        if re.match(r"^/[^/]+/[^/]+\.git/", path):
            return self.git_http(u)
        raw = self.body()
        try:
            data = json.loads(raw) if raw else {}
        except ValueError:
            return self.send_json(400, {"message": "Problems parsing JSON"})
        if path == "/healthz":
            return self.send_json(200, {"ok": True})
        if not (self.headers.get("Authorization") or path.startswith("/__stub/")):
            return self.send_json(401, {"message": "Requires authentication"})
        with LOCK:
            try:
                code, obj, extra = self.api(self.command, path, parse_qs(u.query), data)
            except Exception as e:  # a stub: say what broke
                code, obj, extra = 500, {"message": f"stub error: {e}"}, None
        self.send_json(code, obj, extra)

    def api(self, method, path, q, b):
        if path == "/graphql" and method == "POST":
            m = re.search(r'"?id"?\s*[:=]\s*"?PR_([^"]+)_(\d+)', json.dumps(b))
            vid = (b.get("variables") or {}).get("id", "")
            mm = re.match(r"PR_(.+)_(\d+)$", vid)
            if mm:
                slug = mm.group(1).replace("_", "/", 1)
                p = STATE["prs"].get(slug, {}).get(mm.group(2))
                if p:
                    p["draft"] = "convertPullRequestToDraft" in b.get("query", "")
                    save()
                    return 200, {"data": {}}, None
            return 200, {"errors": [{"message": "not found"}]}, None
        if path == "/__stub/state":
            return 200, STATE, None
        if path == "/__stub/review" and method == "POST":  # {repo, number, login, state, body?}
            slug, n = b["repo"], str(b["number"])
            p = STATE["prs"][slug][n]
            rid = len(STATE["reviews"].setdefault(slug + "#" + n, [])) + 1
            STATE["reviews"][slug + "#" + n].append({
                "id": rid, "user": {"login": b["login"]}, "state": b.get("state", "APPROVED"),
                "commit_id": sha_of(slug, p["head"]), "submitted_at": now(), "body": b.get("body", "")})
            save()
            return 201, {"id": rid}, None
        if path == "/__stub/webhook" and method == "POST":  # {url, secret, event, payload}
            body = json.dumps(b["payload"]).encode()
            sig = "sha256=" + hmac.new(b["secret"].encode(), body, hashlib.sha256).hexdigest()
            req = urllib.request.Request(b["url"], data=body, method="POST", headers={
                "Content-Type": "application/json", "X-GitHub-Event": b["event"], "X-Hub-Signature-256": sig,
                "X-GitHub-Delivery": f"stub-{time.time_ns()}"})
            try:
                with urllib.request.urlopen(req, timeout=10) as r:
                    return 200, {"status": r.status}, None
            except urllib.error.HTTPError as e:
                return 200, {"status": e.code}, None
        m = re.match(r"^/repos/([^/]+/[^/]+)(/.*)?$", path)
        if not m or not os.path.isdir(repo_dir(m.group(1))):
            return 404, {"message": "Not Found"}, None
        slug, rest = m.group(1), m.group(2) or ""
        if rest == "" and method == "GET":
            return 200, {"full_name": slug, "default_branch": "main", "private": True}, {"X-OAuth-Scopes": "repo, workflow"}
        if rest == "/pulls" and method == "POST":
            c, o = create_pr(slug, b)
            return c, o, None
        if rest == "/pulls" and method == "GET":
            per, page = int(q.get("per_page", ["30"])[0]), int(q.get("page", ["1"])[0])
            opened = [n for n, p in sorted(STATE["prs"].get(slug, {}).items(), key=lambda kv: int(kv[0])) if p["state"] == "open"]
            return 200, [pr_json(slug, n) for n in opened[(page - 1) * per: page * per]], None
        m = re.match(r"^/pulls/(\d+)(/.*)?$", rest)
        if m:
            n, sub = m.group(1), m.group(2) or ""
            if n not in STATE["prs"].get(slug, {}):
                return 404, {"message": "Not Found"}, None
            p = STATE["prs"][slug][n]
            if sub == "" and method == "GET":
                return 200, pr_json(slug, n), None
            if sub == "" and method == "PATCH":
                for k in ("title", "body"):
                    if k in b:
                        p[k] = b[k]
                if b.get("state") in ("open", "closed") and p["state"] != "merged":
                    p["state"] = b["state"]
                save()
                return 200, pr_json(slug, n), None
            if sub == "/reviews" and method == "GET":
                per, page = int(q.get("per_page", ["30"])[0]), int(q.get("page", ["1"])[0])
                return 200, STATE["reviews"].get(slug + "#" + n, [])[(page - 1) * per: page * per], None
            if sub == "/reviews" and method == "POST":
                return self.api("POST", "/__stub/review", q, {**b, "repo": slug, "number": int(n), "login": BOT})
            if sub == "/files" and method == "GET":
                per, page = int(q.get("per_page", ["30"])[0]), int(q.get("page", ["1"])[0])
                return 200, files_of(slug, n)[(page - 1) * per: page * per], None
            if sub == "/commits" and method == "GET":
                per, page = int(q.get("per_page", ["30"])[0]), int(q.get("page", ["1"])[0])
                return 200, commits_of(slug, n)[(page - 1) * per: page * per], None
            if sub == "/merge" and method == "PUT":
                c, o = merge_pr(slug, n, b)
                return c, o, None
        m = re.match(r"^/compare/(.+?)\.\.\.(.+)$", rest)
        if m and method == "GET":
            c, o = compare(slug, unquote(m.group(1)), unquote(m.group(2)))
            return c, o, None
        if rest == "/branches" and method == "GET":
            per, page = int(q.get("per_page", ["30"])[0]), int(q.get("page", ["1"])[0])
            names = git(slug, "for-each-ref", "--format=%(refname:strip=2)", "refs/heads/").stdout.split()
            return 200, [{"name": name} for name in names[(page - 1) * per: page * per]], None
        m = re.match(r"^/git/matching-refs/heads/(.*)$", rest)
        if m and method == "GET":
            prefix = "refs/heads/" + unquote(m.group(1))
            refs = git(slug, "for-each-ref", "--format=%(refname) %(objectname)", "refs/heads/").stdout.splitlines()
            return 200, [{"ref": ref, "object": {"type": "commit", "sha": sha}}
                         for ref, sha in (line.split(" ", 1) for line in refs) if ref.startswith(prefix)], None
        m = re.match(r"^/git/ref/heads/(.+)$", rest)
        if m and method == "GET":
            branch = unquote(m.group(1))
            r = git(slug, "show-ref", "--verify", "--hash", f"refs/heads/{branch}", check=False)
            if r.returncode:
                return 404, {"message": "Not Found"}, None
            return 200, {"ref": f"refs/heads/{branch}", "object": {"type": "commit", "sha": r.stdout.strip()}}, None
        if rest == "/git/refs" and method == "POST":
            ref, sha = str(b.get("ref", "")), str(b.get("sha", ""))
            if not ref.startswith("refs/heads/") or git(slug, "check-ref-format", ref, check=False).returncode:
                return 422, {"message": "Reference name is not valid"}, None
            # An empty old value: update-ref refuses when the branch already stands.
            if git(slug, "update-ref", ref, sha, "", check=False).returncode:
                return 422, {"message": "Reference already exists"}, None
            return 201, {"ref": ref, "object": {"type": "commit", "sha": sha}}, None
        m = re.match(r"^/contents/(.+)$", rest)
        if m and method == "GET":
            c, o = contents(slug, unquote(m.group(1)), q.get("ref", ["main"])[0])
            return c, o, None
        m = re.match(r"^/statuses/([0-9a-f]{7,40})$", rest)
        if m and method == "POST":
            STATE["statuses"].setdefault(slug + "@" + m.group(1), []).append({**b, "created_at": now()})
            save()
            return 201, {"state": b.get("state")}, None
        return 404, {"message": "Not Found"}, None

    def git_http(self, u):
        slug = re.match(r"^/([^/]+/[^/]+)\.git/", u.path).group(1)
        if not os.path.isdir(repo_dir(slug)):
            return self.send_json(404, {"message": "Not Found"})
        body = self.body()
        env = {
            "PATH": os.environ["PATH"], "GIT_HTTP_EXPORT_ALL": "1", "GIT_PROJECT_ROOT": os.path.join(DATA, "repos"),
            "REQUEST_METHOD": self.command, "PATH_INFO": u.path, "QUERY_STRING": u.query,
            "CONTENT_TYPE": self.headers.get("Content-Type", ""), "CONTENT_LENGTH": str(len(body)),
            "REMOTE_USER": BOT, "REMOTE_ADDR": self.client_address[0], "GIT_COMMITTER_NAME": BOT,
            "GIT_COMMITTER_EMAIL": "bot@egret.local",
        }
        if self.headers.get("Content-Encoding"):
            env["HTTP_CONTENT_ENCODING"] = self.headers["Content-Encoding"]
        r = subprocess.run(["git", "http-backend"], input=body, capture_output=True, env=env)
        head, _, payload = r.stdout.partition(b"\r\n\r\n")
        if not _:
            head, _, payload = r.stdout.partition(b"\n\n")
        status, headers = 200, []
        for line in head.decode("latin-1").splitlines():
            k, _, v = line.partition(":")
            if k.lower() == "status":
                status = int(v.strip().split()[0])
            elif k:
                headers.append((k, v.strip()))
        self.send_response(status)
        for k, v in headers:
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def serve(port, tls=None):
    s = ThreadingHTTPServer(("0.0.0.0", port), H)
    if tls:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(*tls)
        s.socket = ctx.wrap_socket(s.socket, server_side=True)
    threading.Thread(target=s.serve_forever, daemon=True).start()


if __name__ == "__main__":
    os.makedirs(os.path.join(DATA, "repos"), exist_ok=True)
    load()
    seed_repos()
    serve(8099)
    serve(8443, (os.environ.get("STUB_CERT", "/certs/stub.crt"), os.environ.get("STUB_KEY", "/certs/stub.key")))
    print("githost stub: http :8099, https :8443", flush=True)
    threading.Event().wait()
