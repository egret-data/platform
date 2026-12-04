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
| A grant of `write, create, manage` on `catalog.schema` is expressible; Ranger enforces create/manage, OPA/embedded catalog do **not** enforce create/manage | `egret-perm-ir/src/matrix.rs:720-770` |
| Per-user long-lived editor pods already exist for Apps (`AppPodLauncher`, subprocess + Kubernetes, idle reaper, per-pod Secret, proxy with route policy) but are marimo-specific and have no egress to engines | `egret-apps/src/launcher.rs`, `egret-bin/src/apps_pod_k8s.rs`, `networkpolicy-apps.yaml` |
| Workflow task pods (W5a) are keyed by (run, attempt) and their NetworkPolicy blocks cluster CIDRs (so in-cluster Trino is unreachable from them) | `worker/k8s/pod_spec.rs`, `networkpolicy-tasks.yaml` |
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

- **New crates:** `egret-dbt-api` (port types, OpenAPI schemas) and `egret-dbt` (store, routes, session manager, launcher impls). Launcher abstraction copied from `egret-apps` (`DbtSessionLauncher` trait; `SubprocessDbtLauncher` for dev/tests, `KubernetesDbtLauncher` for prod). Shared code with Apps is extracted only if it is a clean lift; no forced generalisation in P1.
- **Session pod contract (internal, not public):** HTTP on a pod-local port, authenticated with a per-session bearer secret held by egret. Endpoints: `fs/*` (tree, read, write, move, delete), `git/*`, `dbt/invoke` (argv + env, streams log lines), `dbt/preview`, `dbt/compile`, `manifest`. The server never executes user SQL itself; it only forwards requests from egret.
- **Image `egret-dbt`:** Python 3.12, `dbt-core` 1.10.x, `dbt-trino` (pinned), `sqlfluff` + `sqlfluff-templater-dbt`, `shandy-sqlfmt`, `git`, `openssh-client`. Non-root, read-only root FS except `/workspace`, `/tmp`, `~/.dbt`. Built in CI like `apps-image`.
- **Network:** a new NetworkPolicy `networkpolicy-dbt.yaml`: egress to DNS, egret, the configured engine endpoints, and the git remote / dbt hub (public internet, metadata and cluster CIDRs denied except the engine endpoints). Configured, not authored by users.
- **Credentials into the pod:** never stored in the image or PVC. Per command, egret passes `EGRET_ENGINE_TOKEN` (fresh JWT) and, for git operations only, the git credential via a short-lived askpass/ssh-agent socket. `profiles.yml` is generated by egret and reads `env_var('EGRET_ENGINE_TOKEN')`.
- **Token lifetime:** engine JWTs live 15 min. A `dbt build` longer than that would fail mid-run. P0 spike measures whether `dbt-trino` re-reads the token per query; if not, the dbt session gets its own minter TTL (config `dbt.engine_token_ttl_s`, default 3600, capped) with the same claims.
- **Personal schema provisioning:** on first session for (user, project): create schema `<dev_catalog>.dbt_<username>` through egret's admin connection to the engine, then add a perm grant (`write, create, manage` on that schema) for the user, recompile permissions. Idempotent; shown on the project settings page. Requires the dev catalog's engine to enforce create/manage (Ranger); on OPA-only profiles the schema is still created but the UI warns that create/manage are not enforced there.

## 5. Data model (migrations 0249+)

- `dbt.projects` — id, workspace_id, name, repo_url, default_branch, subdirectory (project root inside the repo), git_secret_id → workspace_secrets, engine_database_id → query registry connection (Trino), dev_catalog, dbt_version, created_by, timestamps.
- `dbt.sessions` — id, project_id, user_id, state (`starting|ready|stopping|stopped|failed`), pod_ref, volume_ref, branch, last_activity_at, started_at, error.
- `dbt.invocations` — id, session_id, kind (`preview|compile|command`), argv (text[]), git_sha, status (`queued|running|success|error|cancelled`), started_at, finished_at, log object key, run_results object key, summary jsonb (node counts by status).
- Permissions (rbac catalog + role seeding migration): `dbt:read` (see projects, open read-only), `dbt:develop` (sessions, edit, run in personal), `dbt:manage` (create/edit projects, git binding, prod binding in P3).
- Workspace feature key `dbt` (default off), depends on nothing in P1.

## 6. Public API (P1) — to be locked in `openapi.json` before FE/BE work in parallel

All under `/api/ws/{workspace}/dbt`. Session-scoped calls return 409 `session_not_ready` while the pod starts.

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
| `POST .../lint`, `POST .../format` | sqlfluff lint (diagnostics) / fix; sqlfmt or prettier format of one file (P2) |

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

- **Token lifetime vs long runs** (section 4) — settled by P0.
- **Pod start-up latency** — W5a pods start in ~3–6 s on kind; plus dbt parse. Sessions are long-lived to hide it; first open shows a progress state.
- **Privilege via personal schema** — the grant is scoped to one schema and to the user; schema names are derived from the egret username and validated as identifiers.
- **Git credential exposure** — never written to disk in the pod; askpass socket per git command; secret read audited.
- **Arbitrary code in dbt projects** (macros, `run_query`, Python models are not supported on Trino) runs inside the user's own pod with the user's own identity: no escalation beyond the user, which matches dbt Cloud. Pod is non-root, no service-account token, restricted egress.
- **Resource use** — one pod per active (user, project); idle reaper; per-workspace cap on concurrent sessions (config `dbt.max_sessions_per_workspace`, default 20).
