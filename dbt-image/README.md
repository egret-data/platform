# egret-dbt session image

One container per (user, project) session. `egret_dbt_server` is a stdlib-only HTTP server
(`EGRET_DBT_PORT`, bearer `EGRET_DBT_TOKEN`, working copy under `EGRET_DBT_WORKSPACE`) exposing
`/init`, `/fs/*`, `/git/*`, `/info`; only egret calls it (spec section 6). `dbt/*` endpoints land in P1a-4.

- `requirements-1.10.txt`, `requirements-1.11.txt`, `requirements-1.12.txt`: one image per dbt
  minor (G7c), selected with `--build-arg DBT_MINOR=1.10` (default `1.10`) and published as
  `egret-dbt`, `egret-dbt-1.11` and `egret-dbt-1.12`. Every file pins `dbt-starrocks==1.12.3` and
  its own `dbt-core`/`dbt-trino` range; sqlfluff and sqlfmt are exact pins.
- `POST /lint` and `POST /format` (`egret_dbt_server/lint.py`): sqlfluff (jinja templater, dialect trino) and sqlfmt run as child processes on stdin/stdout. Input at most 1 MiB, 30 s deadline (`EGRET_DBT_LINT_TIMEOUT`), two runs at a time (a third waits up to 5 s, `EGRET_DBT_LINT_WAIT`, then gets 409 `session_busy`), nothing written to disk. A `.sqlfluff` in the project overrides the egret defaults in `egret_dbt_server/lint_home/.sqlfluff` (dialect trino); the child's `HOME` is that directory, so the default holds under every launcher, including `subprocess` where HOME is the developer's own and would otherwise give `No dialect was specified` (400). `--dialect` is not used because a command-line dialect would beat the project's own `.sqlfluff`. A failing tool's message is cut to its last meaningful line without paths (no traceback); the dbt templater is not used because it needs a warehouse connection and writes `target/`.
- `packages/egret_overrides/macros`: egret-owned override of `trino__list_relations_without_caching`
  (the stock macro reads `system.metadata`, which members cannot). dbt only prefers a package's
  macro over the adapter's when the root `dbt_project.yml` has a `dispatch:` entry, which user
  projects do not, so the server copies the file as `egret_overrides.sql` into the first
  `macro-paths` directory of the project before each dbt run, hides it from the file tree and
  lists it (anchored, gitignore-escaped) in `.git/info/exclude`. The file starts with an
  `egret-managed` marker line: only a file with it, at that path, is overwritten or hidden. Nothing
  is installed (and a warning is logged to the pod log) when the project defines the macro itself,
  when its own `egret_overrides.sql` sits at the target path, or when the path is a link/directory.
  `macro-paths` is read with PyYAML: lists (block/flow), a single string, or absent (`macros`);
  Jinja, absolute and `..` entries are dropped, and an unparsable `dbt_project.yml` means `macros`.
- Tests: `python3 -m unittest discover -s tests -t .` (needs `git`; no dbt required).
- Dev without a cluster: `dbt.launcher = "subprocess"` and `dbt.allow_dev_launcher = true` (config validation refuses subprocess otherwise) with `dbt.command = ["env", "PYTHONPATH=/abs/dbt-image", "EGRET_DBT_OVERRIDES=/abs/dbt-image/packages/egret_overrides", "python3", "-m", "egret_dbt_server"]`

## mTLS (#961)

With `EGRET_DBT_TLS_CERT`, `EGRET_DBT_TLS_KEY` and `EGRET_DBT_TLS_CA` set (file paths), the session
server and the git sidecar serve TLS 1.3 only and require a client certificate signed by that CA;
the bearer is still checked on top. Setting only some of the three is a start-up error (exit 2).
With none set the server speaks plain HTTP, as before.

- The CA file must have `basicConstraints CA:TRUE` and `keyUsage keyCertSign`, and the pod and
  client certificates an authority key identifier: Python 3.13+ verifies strictly.
- A readiness check cannot use `httpGet` (the kubelet has no client certificate):
  `python -m egret_dbt_server.probe <port>` completes a TLS handshake against the CA and exits 0
  when the listener is up.
- In a pod the key is a file readable by group 1000 (mode 0440). User dbt code in the `dbt`
  container runs as uid 1000 and can read it; the exposure is limited to impersonating that one
  session's own server to egret, whose client only talks to that pod's name.
