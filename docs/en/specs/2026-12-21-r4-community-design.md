# R4 Community — design

- Date: 2026-12-21 · Author: Egret Lead · Status: draft, product decisions accepted by PO (Q1–Q6)
- Roadmap row: `docs/en/plans/2026-12-11-product-roadmap.md` §3, "R4 Community".
- Plan: `docs/en/plans/2026-12-21-r4-community.md`
- Input: first-run static audit by Egret Frontend on platform `659473bbb` and docs `0ebb61d` (kept outside git; its findings are summarised in §2).

## 1. Goal and exit bar

A new person finds Egret, runs it on their own machine in minutes, reaches a first dashboard and a first dbt run from the README alone, and knows where to go next for their role, or how to send a first contribution.

**Exit bar.** All of these must hold:

1. From `git clone` on a machine that has the stated prerequisites, the README path reaches a first dashboard and a green dbt run (Studio `dbt build` on `jaffle-shop`) with **≤ 10 minutes of hands-on time**. Image download time is recorded separately and is not counted.
2. Item 1 is measured once by a real person on a clean machine or VM (the user, or someone new to Egret), with times per step recorded in `docs/en/reviews/2026-12-xx-r4-clean-run.md`. Bot reports do not count.
3. A `v0.1.0` release exists: tagged images on GHCR, the chart at `oci://ghcr.io/egret-data/charts/egret` version `0.1.0`, and release notes.
4. The docs site has a "Start here" page for each of the 5 roles and a public roadmap page.
5. CONTRIBUTING gives a working dev setup, and at least 10 open issues carry `good first issue`, each with file pointers and a done-when.
6. The getting-started pages and the 5 role pages exist in Vietnamese. Untranslated pages fall back to English, and the site says so.

## 2. Current state (verified 2026-12-21 against platform `origin/main` @ `659473bbb`)

- **Demo commands** (`justfile:31-85`):
  - `demo-up` builds every image from source (README: 20–40 min first run, never measured, `known-issues.md` "Not verified").
  - `demo-up-ghcr tag=edge` already runs on published images, but the README never names it.
  - dbt needs a separate stack: `demo-dbt-up` / `demo-dbt-up-ghcr`. Even the GHCR variant builds the `demo-dbt` stage locally (`docker-compose.demo-dbt.yml`, `pull_policy: build`, `DEMO_BASE` = the published `egret-backend-demo`).
- **Published images** (`images.yml`): `egret-backend`, `egret-backend-demo`, frontend, renderer, apps, dbt (3 minors), plugin-host, task-helper. On `main` → `edge`; on a `v*` tag → `X.Y.Z`, `X.Y`, `latest`, plus the chart. There is no `egret-backend-demo-dbt` image and no tag yet. `Chart.yaml` is `version: 0.1.0`, `appVersion: edge`.
- **dbt seed** (`deploy/demo/seed-dbt.sh`): creates the Trino connection, git secret, project `jaffle-shop` and the git-host row. It creates no environment and no job. The final line prints `member-sso / Member12345!`, while `demo-stack.md:161` writes `member-sso@egret.local`.
- **README** (`README.md`, `README.vi.md`): no dbt row or dbt step; advertises `admin-sso`/`member-sso`, which open "No workspaces yet"; says 37 crates (43 real).
- **Docs site** `platform/get-started/`: overview, concepts, quick-start (the from-source *dev* setup, which collides with the README's demo "Quick start"), run-the-demo-stack (no dbt), first-login-tour, first-dashboard. No first-dbt-run page. dbt Studio pages carry a "Draft" banner and placeholder screenshots. No contributor section, no role pages, no roadmap page, no i18n folder.
- **Contributor path**: `CONTRIBUTING.md:43-48` omits `just migrate`/`just init`, frontend setup, JDK/Maven/Valkey, Node version; `:8` points at the old `docs/superpowers/specs/` folder instead of `docs/en/specs/`; `justfile:194` says GitHub CI is out of quota, contradicting `ci.yml`. No `frontend/README.md`, no `.nvmrc`. 0 open issues labelled `good first issue`.

## 3. Decisions (PO, 2026-12-21, all accepted as proposed)

| # | Decision |
|---|---|
| Q1 | `just demo-up` uses published GHCR images by default; building from source stays as an option. README states RAM, disk and Docker requirements. |
| Q2 | Cut `v0.1.0` first. The Lead asks the user before pushing the tag or making packages public, and tells PO after. |
| Q3 | Seeded small dbt sample on Trino, fixed synthetic data, no external network. Getting-started walks the user to run it in Pipelines. Connecting your own git repo is a side docs item. |
| Q4 | About 15 S-sized starter issues, each with file pointers and a done-when. PO reviews the drafts before they are created. No KI, permission or security issues. |
| Q5 | A public roadmap docs page from the roadmap table: statuses and goals only, no dates, KIs or severities. |
| Q6 | 5 roles (analyst, data engineer, governance/admin, business user, contributor), each a "Start here" page of about 5 tasks. Vietnamese covers getting-started and the 5 role pages only. |

Order: v0.1.0 → demo on images + dbt seed + getting-started → clean-machine retest → role pages + public roadmap → contributor guide + good-first-issues → Vietnamese.

## 4. Design

### 4.1 One demo command, dbt included (approaches considered)

- **A (chosen): publish `egret-backend-demo-dbt`, make `just demo-up` pull it.** `images.yml` builds the existing `demo-dbt` Dockerfile stage on top of `egret-backend-demo` and pushes it with the same tag rules. `docker-compose.demo.ghcr.yml` points `egret` at it. `just demo-up` = GHCR, dbt included, no local build. Cost: one more image per build (the stage adds only the dbt runtime layer).
- B: keep the local `demo-dbt` build on top of the GHCR base. Rejected: still a local build of several minutes, and the hands-on clock in exit bar item 1 would include it.
- C: two demo commands as today, README explains both. Rejected: the audit shows newcomers pay for the wrong stack first (gap 1, 4).

Commands after R4 (names are the contract for docs and tests):

| Command | Does |
|---|---|
| `just demo-up [tag]` | Preflight, then GHCR images (`tag` default read from `deploy/demo/DEMO_TAG`), dbt included, wait, seed, seed-dbt. |
| `just demo-up-build` | Same stack built from source (today's `demo-dbt-up`). |
| `just demo-down` / `just demo-reset` | Unchanged semantics; they now also cover the dbt services and volumes. |
| `demo-up-ghcr`, `demo-dbt-up`, `demo-dbt-up-ghcr`, `demo-dbt-reset` | Kept for one release as aliases that print a one-line deprecation pointing at the new name. |

Tag default: the justfile reads `deploy/demo/DEMO_TAG` (one line). It holds `edge` on `main` and is set to the version in the release commit, so a checkout of `v0.1.0` pulls `0.1.0` images.

### 4.2 Preflight

`deploy/demo/preflight.sh`, run first by `demo-up` and `demo-up-build`. Exits non-zero with one line per failed check and its fix:

| Check | Pass when | Message on fail (contract) |
|---|---|---|
| Docker | `docker info` succeeds | `preflight: Docker is not running. Start Docker and retry.` |
| Compose v2 | `docker compose version` succeeds | `preflight: Docker Compose v2 is required (docker compose, not docker-compose).` |
| Memory | memory Docker can use ≥ 5.5 GiB (`docker info --format '{{.MemTotal}}'`; a 6 GiB Docker Desktop setting reports about 5.8 GiB, so the check allows that margin; `<N>` is rounded down to one decimal so it never reads as passing) | `preflight: Docker can use <N> GiB of memory; the demo needs 5.5 GiB.` |
| Disk | free space on Docker's data root ≥ 15 GiB; when that path does not exist on the host (Docker Desktop, Colima: the root is inside a VM) or `df` fails, check `$HOME` instead and name it in the message | `preflight: <N> GiB free on <path>; the demo needs 15 GiB.` |
| Port | `${EGRET_DEMO_PORT:-8080}` not in use | `preflight: port 8080 is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack).` |

`EGRET_DEMO_SKIP_PREFLIGHT=1` skips it. Thresholds come from the clean-machine measurement (exit bar item 2) and are updated there if wrong.

### 4.3 dbt seed: environment and job

`seed-dbt.sh` additionally creates, idempotently by name:
- environment `dev-demo` for `jaffle-shop` (target catalog `memory`, schema `jaffle_shop`), and
- job `build-all` in that environment running `dbt build`, no schedule.

It ends by printing the exact login line used by the docs: `dbt demo ready: <url>/pipelines/<ws> — sign in as admin@egret.local / Admin12345!` (the local admin, who is in the workspace; SSO users are documented separately). Request bodies use the existing dbt environment and job endpoints; no API change.

### 4.4 Docs

- README (+ `README.vi.md`): Quick start = prerequisites with numbers, `git clone`, `just demo-up`, sign in as the local admin, "first dashboard" and "first dbt run" links. A dbt Studio row in Highlights. Crate count removed (it drifts). SSO users: one line saying they need a workspace grant first.
- Docs site:
  - `get-started/quick-start.md` becomes the demo quick start (content of today's `run-the-demo-stack.md` top half); the from-source page moves to `contribute/dev-environment.md` with a redirect.
  - New `get-started/first-dbt-run.md` (about 10 min, same shape as `first-dashboard.md`): Pipelines → `jaffle-shop` → Develop → `dbt build` → results; then Jobs → `build-all` → Run → green in Runs. Real screenshots.
  - Side page `explore/dbt-studio/connect-your-repo.md` (Q3 side item).
  - `start-here/{analyst,data-engineer,governance-admin,business-user,contributor}.md`, about 5 linked tasks each.
  - `roadmap.md`, generated from the roadmap table by `scripts/public-roadmap.mjs` in the platform repo: columns Release, Goal, Status; drops dates, KI ids, severities and any line marked internal.
  - `contribute/`: dev-environment, testing (from `docs/en/testing/db-gated-tests.md`), architecture overview, adding a REST route.
  - Vietnamese through Docusaurus i18n (`i18n/vi/docusaurus-plugin-content-docs/current/…`) for get-started and start-here only; a banner component on untranslated pages in `vi`.

### 4.5 Release v0.1.0

- Release notes `docs/en/releases/v0.1.0.md` (what is in it by area, how to run it, known limits), also used as the GitHub release body.
- Release commit: `deploy/demo/DEMO_TAG` = `0.1.0`; README quick start pins nothing else.
- Tag push and package visibility: only after the user says yes. `images.yml` already handles `v*`.

## 5. API contract

No REST API change. `openapi.json` is untouched. The contract between tasks is the command table (§4.1), the preflight messages (§4.2), the seed names `dev-demo` / `build-all` (§4.3) and the docs paths (§4.4).

## 6. Out of scope

Production install on Docker/VM (R3 covers Kubernetes), a dev-stack Trino with catalogs (KI-138 residual, stays a known issue), Discussions or chat setup (user decision, not code), translation beyond §4.4.

## 7. Risks

- GHCR packages may still be private: `just demo-up` then fails on pull. Preflight cannot see this; the docs say how to fall back to `demo-up-build`, and the release task checks anonymous pull.
- `demo-dbt` stage on arm64: the clean-machine run must say which architecture it used.
- Screenshots need a running demo: the docs tasks that need them run after the image tasks and reuse one stack, started and stopped by the Lead under the resource rules.
