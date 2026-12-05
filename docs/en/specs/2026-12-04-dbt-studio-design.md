# dbt Studio (web IDE for dbt projects): design

> **Status:** spec, canonical (English). Supersedes the open questions of `2026-10-25-dbt-studio-and-git-environments-design-notes.md` for the **first releases only**; the environment/GitOps model for workflows stays in those notes.
> **Date:** 2026-12-04.
> **Inputs:** `2026-10-25-dbt-studio-ide-feature-research.md`; the dbt Studio IDE docs (re-read 2026-12-04: develop-in-studio, ide-user-interface, lint-format, keyboard-shortcuts, develop-studio-ai, autofix-deprecations); a code survey of `origin/main` @ 4ddc9062d.

## 1. Goal

A dbt Studio inside egret: a user opens a dbt project that lives in git, edits it in the browser, previews and compiles models, runs `dbt build/run/test` against **real data under their own engine identity**, writes only to **their personal schema**, and commits/pushes a branch for review. Feature parity target is the dbt platform Studio IDE minus AI (section 9).

## 2. Facts this design rests on (checked 2026-12-04)

| Fact | Where |
|---|---|
| Egret has no dbt code and no git library (`git2`/`gix` absent) | `git grep`, `Cargo.lock` |
| Per-user engine JWT (`aud: engine`, 15 min TTL) is minted for any `users` row; Trino gets it as bearer, StarRocks as `authentication_jwt` password | `egret-bin/src/engine_minter.rs`, `egret-query/src/execution/mod.rs:50` |
| Service accounts are first-class principals (`users.provider='service'`) and can run SQL (`execute_as`) | `migrations/0229`, `egret-query-api/src/port.rs:158` |
| A grant of `write, create, manage` on `catalog.schema` is expressible; Ranger enforces create/manage; OPA, the embedded catalog and iceberg-rest do **not** (so personal-schema mode is Ranger-only, §11.5) | `egret-perm-ir/src/matrix.rs:720-770` |
| Per-user long-lived editor pods already exist for Apps (`AppPodLauncher`, subprocess + Kubernetes, idle reaper, per-pod Secret, proxy with route policy) but are marimo-specific (no PVC, fixed port) and have no egress to engines; copy and adapt, do not lift (§11.7) | `egret-apps/src/launcher.rs`, `egret-bin/src/apps_pod_k8s.rs`, `networkpolicy-apps.yaml` |
| Workflow task pods (W5a) are keyed by (run, attempt); any new pod is kept out of the engines by the engine **ingress** allow-list (`networkpolicy-engines.yaml`), §11.6 | `worker/k8s/pod_spec.rs`, `networkpolicy-tasks.yaml` |
| Monaco (+ `monaco-yaml`) is the editor in SQL Lab, workflows and namespace files; no LSP anywhere | `frontend/src/components/monaco/MonacoEditor.tsx` |
| Workspace secrets support `kubernetes.io/basic-auth` (PAT) and `kubernetes.io/ssh-auth` (deploy key) types but have no workspace-level CRUD route | `egret-secrets/src/secret_type.rs`, `workspace_secrets.rs` |
| Latest migration on main: `0248` | `migrations/` |

## 3. Decisions (defaults taken; revisit if the product owner disagrees)

| # | Question (from the 2026-10-25 notes) | Decision for the first releases |
|---|---|---|
| D1 | Scope | **dbt only.** No environment dimension for workflows, KV, namespace files. Environments are *personal* (P1) and *prod* (P3). uat later. |
| D2 | Where dbt runs | **dbt-core in a per-(user, project) dev pod** ("dbt session"), modelled on the Apps edit pod, not on W5a task pods (those are per run and cannot reach engines). |
| D3 | First engine | **Trino in JWT mode** (`dbt-trino`, `method: jwt`). StarRocks (`dbt-starrocks`, needs `dbt-core>=1.9`) in P4. |
| D4 | Identity in personal | Runs **as the user** with a fresh engine JWT injected per command. Reads follow the user's grants and clearance; nothing extra granted except the personal schema. |
| D5 | Where writes go in personal | A **personal schema** `dbt_<username>` in a per-project dev catalog, created by egret with a `write, create, manage` grant to the user only. The generated `profiles.yml` targets it. Not a security boundary beyond the user's own grants (a user with prod write rights can still write prod, as in dbt Cloud). |
| D6 | Git depth | **Real repository.** External GitHub/GitLab/any HTTPS or SSH remote, credentials in a workspace secret (PAT or deploy key). Clone, branch, pull, commit, push, diff, revert, prune; protected default branch (no commits on it, prompt for a new branch). Merge-conflict editing in P2. Egret-managed repos: later. |
| D7 | Durability of the working copy | Each dev session has a **persistent volume** per (user, project) holding the clone. Pod is reaped when idle (default 60 min, like dbt Cloud); the volume stays, so "saved but uncommitted" survives. Unsaved buffers live in browser local storage. |
| D8 | Prod runs / scheduling | P3: an `egret.dbt` workflow task that runs a pinned git ref as a **workspace service account**, writing to the prod target. Separate permissions for editing, binding prod, and running prod. |
| D9 | AI (dbt Wizard/Copilot) | Out of scope. |

## 4. Architecture

```
Browser (React, /dbt/*)
  │  REST + SSE (logs)                         per-user, per-project
  ▼
egret-server ── crate egret-dbt ─────────────► dbt session pod (image egret-dbt)
  - projects, sessions, invocations (Postgres)    - small Python HTTP server (dbt-core `dbtRunner`, git CLI)
  - auth, RBAC, audit, rate limits                - /workspace = PVC with the clone
  - mints engine JWT per command                  - talks to Trino with the JWT (bearer)
  - resolves git credential secret                - talks to the git remote (HTTPS/SSH)
  - launcher: subprocess | kubernetes
```

- **New crates:** `egret-dbt-api` (port types, OpenAPI schemas) and `egret-dbt` (store, routes, session manager, launcher impls). Launcher copied and adapted from `egret-apps` (`DbtSessionLauncher` trait; `SubprocessDbtLauncher` with a host directory for dev/tests, `KubernetesDbtLauncher` with a PVC per (user, project) **not owned by the Pod** for prod). Shared pod/secret helpers are extracted only after both users exist.
- **Session pod contract (internal, not public):** HTTP on a pod-local port, authenticated with a per-session bearer secret held by egret. The server holds **one persistent in-process `dbtRunner`** (re-parse 0.4–0.7 s vs ~5 s per CLI spawn, §11.3). Endpoints: `fs/*` (tree, read, write, move, delete), `git/*`, `dbt/invoke` (argv + env, streams log lines), `dbt/preview`, `dbt/compile`, `manifest`. The server never executes user SQL itself; it only forwards requests from egret.
- **Image `egret-dbt`:** Python 3.12, `dbt-core>=1.10.23,<1.11` + `dbt-trino>=1.10.6,<1.11` (move to the next pair once dbt-trino supports it), `sqlfluff==4.6.0` (jinja templater; the dbt templater is not installed, P2) + `shandy-sqlfmt==0.32.0`, `git`, `openssh-client`. Non-root, read-only root FS except `/workspace`, `/tmp`, `~/.dbt`. Built in CI like `apps-image`.
- **Network:** two parts (§11.6): (a) `networkpolicy-dbt.yaml`, pod egress to DNS, egret, engine TCP 8443 and public 443/22 (pod/service/API-server/metadata CIDRs excepted); (b) one ingress rule added to `networkpolicy-engines.yaml` admitting `app: egret-dbt` on 8443. Configured, not authored by users.
- **Engine TLS:** Trino JWT mode serves HTTPS 8443 only; the generated profile uses `http_scheme: https`, port 8443 and the engine CA bundle mounted from config (`cert: false` only in the demo stack).
- **Relation listing:** dbt-trino reads `system.metadata.materialized_views`, which non-admin users cannot read. The image ships a `trino__list_relations_without_caching` override macro installed as an egret-owned package (not in the user's repo).
- **Credentials into the pod:** never stored in the image or PVC. Per command, egret passes `DBT_ENV_SECRET_EGRET_ENGINE_TOKEN` (the secret prefix makes dbt refuse `env_var` of it outside profiles.yml) (fresh JWT) and, for git operations only, the git credential via a short-lived askpass/ssh-agent socket. `profiles.yml` is generated by egret and reads `env_var('DBT_ENV_SECRET_EGRET_ENGINE_TOKEN')`.
- **Token lifetime:** dbt-trino renders the profile once per invocation, so a token expiring mid-run fails the next statement (§11.4). Each invocation gets a fresh token minted with its own TTL (config `dbt.engine_token_ttl_s`, default 3600, max 14400) and the same claims; invocations are cancelled at that TTL. A refreshing in-pod proxy is a later option.
- **Personal schema provisioning:** on first session for (user, project): add a perm grant (`write, create, manage` on `<dev_catalog>.dbt_<username>`; `manage` is required because dbt drops/renames) for the user and recompile permissions; dbt then creates the schema itself. Idempotent; shown in the session status. Supported **only** when the project's engine is on a Ranger-compiled profile; project creation is refused (422 `personal_schema_unsupported`) for OPA, embedded-catalog or iceberg-rest profiles. The session reports `provisioning` until the Ranger policy refresh has applied the grant.
- **Preview of models:** `dbt show` needs upstream models built in the personal schema (or `--defer` from P3); the UI says so when a preview fails on a missing relation.

## 5. Data model (migrations 0249+)

- `dbt.projects` — id, workspace_id, name, repo_url, default_branch, subdirectory (project root inside the repo), git_secret_id → workspace_secrets, engine_database_id → query registry connection (Trino), dev_catalog, dbt_version, created_by, timestamps.
- `dbt.sessions` — id, project_id, user_id, state (`starting|provisioning|ready|stopping|stopped|failed`), pod_ref, volume_ref, branch, last_activity_at, started_at, error.
- `dbt.personal_schemas` (migration 0252) — user_id, catalog, schema_name; PK (user_id, catalog), `UNIQUE (catalog, schema_name)`. **Accepted (2026-12-04):** one personal schema per (user, catalog), i.e. a schema per catalog, not one name reused across catalogs. The durable owner of a personal schema: granted once per (user, catalog) and **never re-issued** to anyone else, even after the user's sessions, the project or the user's email are gone (no FK to `users`, so deleting a user does not free the name). Allocation inserts the readable name `dbt_<local part>` and, on a unique-constraint conflict (another user, or a race), tries `_<6 hex>`, `_<12 hex>`, `_<32 hex>` of the user id. `dbt.sessions.stopping_at` records the last stop attempt. **Naming (P1a-3a fix):** every new name is `dbt_<sanitised local part>_<first 6 hex of sha256(user_id)>`, with no readable-name fallback, so a user whose local part equals a shared schema (`analytics`) can never be granted `dbt_analytics`. The local part is cut so the name stays within 63 characters and the suffix is kept. Rows already in the table keep the name they were issued.
- `dbt.invocations` — id, session_id, kind (`preview|compile|command`), argv (text[]), git_sha, status (`queued|running|success|error|cancelled`), started_at, finished_at, log object key, run_results object key, summary jsonb (node counts by status).
- Permissions (rbac catalog + role seeding migration): `dbt:read` (see projects, open read-only), `dbt:develop` (sessions, edit, run in personal), `dbt:manage` (create/edit projects, git binding, prod binding in P3).
- Workspace feature key `dbt` (default off), depends on nothing in P1.

**Personal-schema grant (P1a-3c).** Session start calls `RangerProvisioner`: it resolves `dev_catalog` to `registry.catalogs` (must be attached to the project's engine), writes one explicit `perm.grants` allow for the user on `(catalog, schema)` with actions `read, write, create, manage` (idempotent, advisory-locked, audited as `dbt_personal_schema:grant`), recompiles the engine's authz service in the same transaction, then waits up to `dbt.policy_wait_secs` (default 90) until a plugin reports holding the new `policy_version` (`policy.ranger_plugin_downloads`). Ranger-only: other mechanisms fail with a clear error, since OPA/embedded/iceberg-rest do not enforce `create`/`manage`. A timeout fails the session but keeps the grant, so a retry only waits for the plugin. The Ranger refresh interval itself is not measured (~35–40 s observed in P0).

## 6. Public API (P1) — to be locked in `openapi.json` before FE/BE work in parallel

All under `/api/ws/{workspace}/dbt`. Session-scoped calls return 409 `session_not_ready` while the pod starts or the personal-schema grant is being applied.

| Method & path | Purpose |
|---|---|
| `GET/POST /projects`, `GET/PATCH/DELETE /projects/{id}` | Project CRUD (`dbt:manage` for writes) |
| `POST /projects/{id}/test-connection` | Clone dry-run with the git credential; engine reachability |
| `POST /projects/{id}/session` | Start or resume my session (returns state; idempotent) |
| `GET /projects/{id}/session` | Session state, branch, git status summary |
| `DELETE /projects/{id}/session` | Stop (restart = stop + start) |
| `GET /projects/{id}/session/files?path=` | Tree (with git status flags M/A/D/?) |
| `GET/PUT/DELETE /projects/{id}/session/file?path=` | Read / save / delete a file |
| `POST /projects/{id}/session/file/move` | Rename or move |
| `GET /projects/{id}/session/git/status`, `.../git/diff?path=` | Changes list, diff for one file (old + new text) |
| `POST .../git/{pull,commit,push,checkout,branch,revert,prune}` | Git actions; commit refused on the protected default branch (422 `protected_branch`) |
| `GET .../git/branches` | Local + remote branches |
| `POST .../preview` | `{sql? , path?, selection?, limit (default 500, max 10000)}` → rows + columns + compiled SQL; unsaved text accepted |
| `POST .../compile` | `{sql?, path?}` → compiled SQL |
| `POST .../invocations` | `{command: "build" | "run" | "test" | "seed" | "snapshot" | "compile" | "parse" | "deps" | "ls" | "docs generate" | "clean" | "debug", select?, flags?}` — argv is built server-side from an allowlist; free-form shell is never accepted |
| `GET .../invocations`, `GET .../invocations/{id}` | History + summary + node results |
| `GET .../invocations/{id}/logs` | SSE stream of log lines; full log after completion |
| `POST .../invocations/{id}/cancel` | Cancel |
| `GET .../manifest/lineage?select=2+model+2` | DAG nodes/edges for the Lineage tab (from `manifest.json`) |
| `GET .../manifest/index` | Models, sources, macros, columns for autocomplete |
| `POST .../lint`, `POST .../format` | sqlfluff lint (diagnostics) / fix; sqlfmt format of one file (P2). Pod side: jinja templater (the dbt templater needs a warehouse connection and writes `target/`), dialect trino, project `.sqlfluff` overrides the egret defaults, input <= 1 MiB, 30 s deadline, two runs at a time (a third waits up to 5 s, then 409 `session_busy`), stdin/stdout only, the child gets the egret `HOME` so the default dialect does not depend on the launcher, tool errors are cut to one line without a traceback; audit records path and bytes |

### 6.1 Locked contract (2026-12-04, PR `feat/dbt-api-contract`, contract only)

The table above is the intent; the locked shapes live in `openapi.json` (35 operations, tag `dbt`, every handler except the permission gate answers 501 `not_implemented` until P1a step 2+). Refinements made while locking:

- **Schema names** are prefixed `Dbt` (component names are global). Orval hooks are `dbt` + PascalCase operationId, e.g. `dbtListProjects`.
- **Permissions per endpoint:** `dbt:read` = project list/get only; `dbt:manage` = project create/update/delete/test-connection (seeded to `ws_admin` only); `dbt:develop` = every `/session/...` route including the session GETs (seeded to `ws_editor` and `ws_admin`). A read-only user therefore cannot open a session. Migration is `0249_dbt_permissions.sql`.
- **Feature off** (the default) answers 403 `feature_disabled` on every `/dbt` route, before any permission check.
- **Error codes:** 401; 403; 404; 409 `session_not_ready`; 409 `file_changed` (save with stale `base_sha256`); 422 `protected_branch`; 422 `personal_schema_unsupported`; 501 `not_implemented`. Bodies are `{error, code}`.
- **Projects:** `PATCH` accepts `clear_git_secret: bool` to detach the credential. `test-connection` returns `{git, remote_default_branch, engine, personal_schema_supported}`.
- **Files:** `GET .../session/files` returns a flat list of `{path, kind: file|dir, git_status: M|A|D|?|null, size}` (`recursive` query flag), not a nested tree. Read returns `{content, encoding: utf8|base64, sha256}`; save takes `{content, base_sha256}` and returns the new sha256.
- **Git:** `POST .../git/branch` creates a branch (`{name, from?}`); `git/diff` returns `{path, old_text, new_text}`.
- **Session (P1a-3a additions, additive):** `DbtSessionDto.dbt_version` (optional, the dbt-core version the session server reports at runtime; `null` until `ready`). The personal schema is `dbt_<email local part>_<6 hex of sha256(user id)>`, the local part lower-cased and restricted to `[a-z0-9_]` (the suffix is always present, §5), taken from `dbt.personal_schemas` (§5): the first start allocates it, every later start (any project in that catalog) reuses it, and a name is never handed to a second user. Session routes answer 501 while `dbt.launcher = "none"` (the default). `DELETE .../session` is idempotent on a stopped session; another user's session is 404 on every verb.
- **Files and git (P1a-3b, additive):** the file and git routes are proxied to the caller's own session server (bearer held by egret only) and need a `ready` session: no session is 404, any other state 409 `session_not_ready`. The first call clones the working copy (repo host vetted by the egress guard, the approved address pinned; the git credential is decrypted per call and sent only on init, pull, push and prune). `GET .../session` now fills `branch` and `git` from the pod once cloned. Pod errors map to: `file_changed` 409, `protected_branch` 422, not found 404, bad path or input 400, everything else 500 with no pod text. `git/commit` with nothing to commit is 400 (`nothing_to_commit`). Deletes, moves and git writes are audited (`dbt_file:*`, `dbt_git:*`), saves are not. New `GET /ws/{workspace}/dbt/git-secrets` (`dbt:develop`) lists `{id, name, kind: token|deploy_key}` of the workspace's basic-auth and ssh-auth secrets (no values, system-managed ones excluded); `DbtLineageNodeDto.original_file_path` (optional) is the node's file relative to the repository root. ssh remotes are checked against `/etc/egret-dbt/known_hosts` in the image (operator-mounted); without it they are refused.
- **Preview:** result is `{columns: ColumnMeta[], rows: any[][], row_count, truncated, compiled_sql, elapsed_ms}`, the same columns+rows shape as SQL Lab (`egret_core::ColumnMeta`).
- **Logs (SSE):** `GET .../invocations/{id}/logs?after=<seq>` is `text/event-stream`; each event is `{seq, ts, level, message}`, so a client can resume after a reconnect.
- **operationIds:** list_projects, list_git_secrets, create_project, get_project, update_project, delete_project, test_project_connection, start_session, get_session, stop_session, list_files, read_file, save_file, delete_file, move_file, git_status, git_diff, git_branches, git_pull, git_commit, git_push, git_checkout, git_create_branch, git_revert, git_prune, preview, compile, start_invocation, list_invocations, get_invocation, invocation_logs, cancel_invocation, manifest_lineage, manifest_index, lint, format.

## 7. UI (P1)

Route `/dbt` (list of projects) and `/dbt/{projectId}` (Studio). Layout follows the dbt Studio IDE:

- **Left:** branch switcher + Git actions button (state-driven: Pull / Commit and sync / Create branch), Changes list (click → diff view), file explorer with M/A/D/• flags and context menu (new file/folder, rename, duplicate, delete, copy path, **copy as ref**).
- **Centre:** Monaco tabs (SQL with Jinja highlighting, YAML via `monaco-yaml` + dbt JSON schemas, Markdown, CSV), breadcrumb, unsaved dot, Cmd/Ctrl-S, local-storage buffers.
- **Bottom console tabs:** Results (preview grid), Compiled code, Lineage (2+model+2 by default, node double-click opens file), Commands (invocation history with status, duration, logs, node results filter, cancel/re-run). Problems and Code quality in P2.
- **Buttons:** Preview (Cmd/Ctrl-Enter, selection-aware), Compile (Cmd/Ctrl-Shift-Enter), Build ▾ (build/run/test × this / +upstream / +downstream / all deps). **Command bar** with history accepting `dbt <command> [--select …]`.
- **Status bar:** session state (starting/ready/idle stopped), engine connection, dbt version, personal schema name, options menu (Restart session, `dbt deps`, `dbt clean`).
- Read-only mode for users with `dbt:read` only.
- Light/dark, 1440/768 per the frontend live-check rules.

## 8. Phases

| Phase | Content | Owner |
|---|---|---|
| **P0 spike** (2–3 d) | Build `egret-dbt` image; in `just demo-up`, run `dbt debug/compile/build` on a sample project (jaffle-shop adapted to the demo Trino catalogs) with a user JWT (`method: jwt`); measure pod cold start and `dbt parse` time; check token-expiry behaviour; prove NetworkPolicy path pod→Trino; check personal-schema grant via Ranger profile. Output: findings appended to this spec. | BE |
| **P1a backend** | Crates, migrations, permissions, feature key, project CRUD, git credential via workspace secret, session launcher (subprocess + k8s), session pod server, file + git endpoints, preview/compile, invocations with SSE logs, lineage + index from manifest, personal schema provisioning, audit events. Helm: image, NetworkPolicy, PVC storage class values. | BE |
| **P1b frontend** | Projects list/settings, Studio layout as in section 7, all P1 endpoints. Starts once section 6 is locked in `openapi.json`. | FE |
| **P1c QA/docs** | Live check on demo stack (admin + `member-sso`), authz tests (non-member, `dbt:read`-only, other user's session), docs page "dbt Studio" in egret-data/docs + screenshots. | QA |
| **P2** | Autocomplete (ref/source/macro/columns from manifest index), go-to-definition, Problems tab (parse errors), sqlfluff lint + fix, sqlfmt/prettier format, merge-conflict resolution, CSV/Markdown preview, `docs generate` viewer, search/replace across files. | FE + BE |
| **P3** | Prod: `egret.dbt` workflow task (service account, pinned ref, prod target), schedule via workflows, **defer** to the latest prod manifest from the Studio, separate permissions for prod binding. | BE + FE |
| **P4** | StarRocks adapter, egret-managed repos, uat environment, autofix deprecations. | BE |

## 9. Out of scope

AI agent (dbt Wizard, Copilot), Semantic Layer/MetricFlow, dbt v2 (Fusion) engine features, commit signing, Explorer-style catalog, multi-project mesh.

## 10. Risks

- **Token lifetime vs long runs** — per-invocation token with `dbt.engine_token_ttl_s` (§11.4); a run longer than the TTL is cancelled with a clear message.
- **dbt 1.10 deprecation** — the pinned pair is behind upstream (1.12); track dbt-trino releases and bump the image.
- **Pod start-up latency** — W5a pods start in ~3–6 s on kind; plus dbt parse. Sessions are long-lived to hide it; first open shows a progress state.
- **Privilege via personal schema** — the grant is scoped to one schema and to the user; schema names are derived from the egret username and validated as identifiers.
- **Git credential exposure** — never written to disk in the pod; askpass socket per git command; secret read audited.
- **Arbitrary code in dbt projects** (macros, `run_query`, Python models are not supported on Trino) runs inside the user's own pod with the user's own identity: no escalation beyond the user, which matches dbt Cloud. Pod is non-root, no service-account token, restricted egress.
- **Stop that fails** — if the launcher cannot stop a pod the session stays `stopping` with the reason; a repeated `DELETE`, project delete, or the reaper (every minute, 5 min after the attempt) retries. A `stopping` row with no pod recorded is failed by the reaper. The reaper re-checks idleness in the same statement that starts the stop, so a request that arrived after it chose the session wins.
- **Replicas (lazy adopt)** — a request may reach any egret replica. One that does not hold the runtime of a `ready` session rebuilds it from the cluster (`launcher.adopt`, which checks the pod labels) and caches it; a failed adopt answers `session_not_ready` and is not retried for 5 s. The adopt is read-only: `dbt.sessions.owner` and the watcher of the session's commands stay with the replica that owns them, and if it dies the reclaim sweep takes both over. The subprocess launcher has no runtime to rebuild and stays single-node.
- **Dev launcher** — `dbt.launcher = "subprocess"` runs sessions on the host with no isolation, so `Config::validate` refuses it unless `dbt.allow_dev_launcher = true` (default false), and egret logs a `warn!` "dev only" whenever it is chosen. The personal schema is granted by `RangerProvisioner` (P1a-3c); `dbt.allow_dev_provisioner = true` (default false) replaces it with a no-op for dev, and the startup reconcile that fails every live session assumes a single egret process. The server binds its own port and reports it in `EGRET_DBT_PORT_FILE`, so the bearer is only ever sent to the process egret started.
- **TLS egret ↔ pod** — plain HTTP in-cluster for P1: a NetworkPolicy admits only egret-backend into the pod, plus a per-session bearer. In-cluster TLS is an open risk, planned for P4.
- **Resource use** — one pod per active (user, project); idle reaper; per-workspace cap on concurrent sessions (config `dbt.max_sessions_per_workspace`, default 20).

## 11. P0 findings (2026-12-04)

Spike code: branch `spike/dbt-studio-p0` (`dbt-image/`, draft PR, not for merge). Stack: `just demo-up-ghcr` (GHCR edge images, **not** a local build), Trino 483 in JWT mode. Everything below was run unless marked **unverified**.

### 11.1 Image (question 1)

`docker run egret-dbt:p0`: Python 3.12.16, dbt-core **1.10.23**, dbt-trino **1.10.6**, sqlfluff 3.5.0 (+ `sqlfluff-templater-dbt`), sqlfmt 0.32.0, git 2.47.3, OpenSSH_10.0p2, user `egret` (non-root). dbt-trino 1.12.0 needs dbt-core>=1.12, so the pin is `dbt-core>=1.10.23,<1.11` + `dbt-trino>=1.10.6,<1.11`. dbt 1.10 prints "update available (1.12.8)" and deprecation notices: consider pinning 1.11/1.12 pairs once dbt-trino supports them.

### 11.2 Sample project on the demo stack (question 2)

Profile: `method: jwt`, `jwt_token: "{{ env_var('EGRET_ENGINE_TOKEN') }}"`, **`port: 8443`, `http_scheme: https`, `cert: false`** (or a CA bundle). The token is minted at run time from the demo signing key (`mint_engine_token.py`, demo only; in production the pod gets it from `MachineIdpEngineMinter`), for a non-privileged user; nothing is committed. `debug`, `parse`, `compile`, `show --limit`, `build` all ran into `dbt_<username>`.

Corrections found while doing it:
- **Trino JWT mode serves HTTPS 8443 only**; the plain 8080 port refuses bearer tokens. The pod needs the engine CA (or `cert: false` in dev).
- dbt-trino lists relations through `system.metadata.materialized_views`; a non-admin user gets `Cannot access catalog system`. Fix: ship a `trino__list_relations_without_caching` override macro (spike: `macros/egret_overrides.sql`) or let egret grant that read via an infra policy. A direct per-user policy is refused on Ranger-compiled profiles.
- `dbt show` on a model needs its upstream models built (or `--defer`); sources must be readable by the user (tpch is not, so the spike copies it to `demo_warehouse.raw`).

### 11.3 Latency (question 3)

Container (no k8s): start to first exec 1.7 s; `dbt --version` 7.9 s (import only). CLI: parse with no `target/` 8.6 s, partial parse 5.1 s, 1 file touched 5.0 s, compile 5.9 s, `show --inline` 5.8 s; RSS 114 MB. In-process `dbtRunner` in one long-lived Python process: import 4.5 s, first parse 4.2 s, later parses **0.4–0.7 s**, compile 1.4 s, show 1.4–1.6 s. **Decision:** the session server must hold a persistent in-process `dbtRunner`; spawning the CLI per action wastes about 5 s each. **Unverified:** pod cold start on kind/k8s (no local backend build was run).

### 11.4 Token lifetime (question 4)

dbt-trino renders the profile once per invocation, so the JWT is **not** re-read per query. With TTL=15 s: many short queries over about 60 s failed at the first statement after expiry (`error 401: JWT expired 3589 milliseconds ago`); one single long query (cross join, longer than TTL) **succeeded**, since Trino validates the token only at request start. **Conclusion:** a separate `dbt.engine_token_ttl_s` **is needed** (section 4 line 58 holds): size it to the longest allowed invocation, or put a refreshing local proxy in the pod (later option). Each `dbt` command gets a fresh token from egret.

### 11.5 Permissions (question 5)

Ranger profile: the user creates tables in `dbt_<username>` only after a grant of `write, create, manage` on that schema (`write` = insert+delete, `create` = create, `manage` = drop/alter/grant/revoke); without it the CTAS is denied. The grant goes through the permission API (`perm.grants`, scope catalog+schema), then the Ranger policy refresh applies it: 35–40 s sufficed in the spike (**poll interval not measured**). `manage` is mandatory (dbt drops/renames relations). After the grant the user can `create schema` herself, so an admin-created schema is optional. **OPA profile (code reading only, not run):** create/drop/alter are AdminOnly and create/manage are not enforceable (`egret-perm-eval/src/trino_ops.rs`, sp2b OPA plan), so personal-schema mode is **unsupported** there, not merely a UI warning; same for iceberg-rest/embedded catalog.

### 11.6 Network (question 6, read from the chart; **kind e2e not run**)

- `networkpolicy-apps.yaml`: egress to DNS and egret:8080 only. Too narrow for dbt (no engine, no git).
- `networkpolicy-tasks.yaml`: "open except" egress (public + excluded CIDRs). Right shape for git and the hub.
- `networkpolicy-engines.yaml`: engine **ingress** is an allow-list (engine namespace and egret pods). A dbt pod is blocked **by this**, not by task egress CIDRs. So a dbt NetworkPolicy needs two parts: a pod egress policy (DNS, engine TCP 8443, public 443/22 with pod/service/API-server/metadata CIDRs excepted) and one added ingress rule in the engine policy admitting `app: egret-dbt` on 8443. Draft: `dbt-image/p0/helm/networkpolicy-dbt.yaml` (rendered OK with `helm template`, not applied to a cluster).

### 11.7 Launcher and storage (question 7)

`AppPodLauncher` is marimo-specific (Secret-by-reference tokens, fixed port, `emptyDir` only, no PVC). Recommendation: **copy and adapt** into a `egret-dbt` launcher now, extract shared pod/secret helpers after the second user exists. The working copy needs a PVC per (user, project), **not owned by the Pod** (so it survives the idle reaper), mounted at the workspace path; the subprocess launcher uses a host directory instead. **Unverified:** PVC behaviour on kind.

### 11.8 Spec points to correct

| Section / line | Correction |
|---|---|
| 2 / line 18 and 4 / line 59 | `manage` is required; on OPA/embedded/iceberg-rest personal-schema mode is unsupported; admin-created schema is optional on Ranger. |
| 2 / line 19 and 4 | Reuse of `AppPodLauncher`: copy, do not lift; add PVC. |
| 2 / line 20 | Task pods are blocked by the engine ingress policy, not by task egress CIDRs. |
| 4 / lines 55-56 | Pin dbt-core/dbt-trino 1.10.x (or newer pair); engines need HTTPS 8443 + CA trust; the dbt NetworkPolicy must come with an engine-ingress change. |
| 4 / line 58 | `dbt.engine_token_ttl_s` is needed; token fixed per invocation. |
| 4 | Add the `system.metadata.materialized_views` access (macro override or infra policy). |
| 5-6 | Preview needs upstream models built or `--defer`; session server = persistent in-process `dbtRunner`. |
| 10 | Replace "settled by P0" with the 11.4 conclusion; add risk: dbt 1.10 deprecation. |

### 11.9 Unverified

kind e2e (NetworkPolicy applied, pod cold start, PVC); OPA behaviour live; Ranger refresh interval; local backend build (GHCR edge images were used).
