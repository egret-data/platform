# R4 Community — implementation plan

> **For agentic workers:** execute task by task, following superpowers `subagent-driven-development`: each task goes to one bot, then QA reviews it before the next task on the same branch.
>
> Every code task:
> - follows `test-driven-development`: write a failing test, run it, paste the red output, then implement;
> - runs the negative tests listed, plus at least 2 mutations of the bot's own choosing;
> - follows `verification-before-completion`: paste the real command output.
>
> Bots do not push, open PRs or create issues; the Lead does.

- Spec: `docs/en/specs/2026-12-21-r4-community-design.md`
- Goal: the spec's exit bar, §1 items 1–6.
- Architecture: no Rust or API change. Shell (justfile, demo scripts) with bash test scripts that stub `docker`/`curl` on `PATH`; one CI change (`images.yml`); docs in both repos; Docusaurus i18n.
- Resource rules for every task:
  - no docker stacks unless the task says so, and then only one at a time, started by the Lead's go-ahead, wait while available RAM < 12G;
  - vitest/tsc/Docusaurus build under `systemd-run --user --scope -p MemoryMax=8G`;
  - cargo (only if needed) under `flock /tmp/egret-rust-build.lock systemd-run --user --scope -p MemoryMax=10G …`.

## Task map

| Task | Branch (platform / docs) | Owner | Depends on |
|---|---|---|---|
| 1 Release notes + `DEMO_TAG` (v0.1.0 prep) | `chore/r4-release-0.1.0` | Egret Backend DS | — |
| 2 Publish `egret-backend-demo-dbt` | `feat/r4-demo-dbt-image` | Egret Backend (Sonnet: CI) | — |
| 3 Preflight script | `feat/r4-demo-one-command` | Egret Backend DS 2 | — |
| 4 One demo command (justfile, compose) | `feat/r4-demo-one-command` (after 3) | Egret Backend DS 2 | 1, 2, 3 |
| 5 dbt seed: environment + job | `feat/r4-demo-one-command` (after 4) | Egret Backend DS 2 | 4 |
| 6 README + getting-started + first-dbt-run | `docs/r4-readme` / docs `docs/r4-getting-started` | Egret Frontend DS | 4, 5 (screenshots) |
| 7 Clean-machine timed run | docs `docs/en/reviews/…` | **the user or a new person** | 1–6 merged, tag pushed |
| 8 Role pages + public roadmap | `feat/r4-public-roadmap` / docs `docs/r4-start-here` | Egret Frontend DS | 6 |
| 9 Contributor guide | `docs/r4-contributing` / docs `docs/r4-contribute` | Egret Backend DS | — |
| 10 Good-first-issue drafts | scratchpad → PO → Lead creates | Egret Frontend DS | 9 |
| 11 Vietnamese (i18n) | docs `docs/r4-vi` | Egret Frontend DS | 6, 8 |

Tasks 1, 2, 3 and 9 can start in parallel. The Lead asks the user before pushing tag `v0.1.0` and before making GHCR packages public (after Tasks 1, 2 and 4 merge).

---

### Task 1: Release notes and demo tag file (v0.1.0 prep)

**Files**
- Create: `docs/en/releases/v0.1.0.md`, `deploy/demo/DEMO_TAG` (content `edge`), `deploy/demo/test-demo-tag.sh`
- Modify: `.github/workflows/oss-hygiene.yml` (run the test)

**Steps**
- [ ] 1.1 Write `test-demo-tag.sh`: asserts `DEMO_TAG` exists, is one line matching `^(edge|[0-9]+\.[0-9]+\.[0-9]+)$`, and that on a checkout whose `git describe --exact-match --tags` is `vX.Y.Z` the file equals `X.Y.Z`. Run it; red (file absent). Paste.
- [ ] 1.2 Create `DEMO_TAG` with `edge`; green.
- [ ] 1.3 Negative: `latest`, `v0.1.0`, an empty file, two lines, trailing spaces each fail (feed them via a temp copy, `DEMO_TAG_FILE=` override). Paste.
- [ ] 1.4 Release notes, from `git log` since the first commit grouped by area (Explore, dbt Studio, Workflows, Data API, Governance, Deploy): what works, how to run (`just demo-up 0.1.0`, `helm install oci://ghcr.io/egret-data/charts/egret --version 0.1.0`), known limits (link the KI page), upgrade note "first release". No KI ids, no internal names.
- [ ] 1.5 Wire into `oss-hygiene.yml`. Commit `chore(release): v0.1.0 release notes and demo tag file`.

Edge cases: a tag on a commit that still says `edge` must fail (this is the guard that the release commit set the version).

### Task 2: Publish `egret-backend-demo-dbt`

**Files**
- Modify: `.github/workflows/images.yml` (a build step after `Build egret-backend-demo`, its digest artifact and the `merge` matrix entry), `.github/workflows/ghcr-cleanup.yml` (keep the new package in its list)
- Create: `deploy/test-images-workflow.sh` (static checks with `yq`)

**Steps**
- [ ] 2.1 Write `test-images-workflow.sh`: asserts that (a) a step builds `deploy/docker/backend.Dockerfile` target `demo-dbt` with build-arg `DEMO_BASE` = the just-built demo image digest, (b) `merge` lists `egret-backend-demo-dbt`, (c) tag rules for it equal those of `egret-backend-demo`, (d) `ghcr-cleanup.yml` lists it. Run; red. Paste.
- [ ] 2.2 Implement; green. `actionlint` clean if available.
- [ ] 2.3 Negative: on `pull_request` the step has `push=false` (assert the output expression); the cache scope is distinct from `egret-backend-demo`'s.
- [ ] 2.4 Mutations ≥ 2 (drop it from `merge`; reuse the demo cache scope); the test catches each.
- [ ] 2.5 Commit `ci(images): publish egret-backend-demo-dbt`. The Lead verifies on the PR's CI that the step builds (no push on PRs).

### Task 3: Preflight script

**Files**
- Create: `deploy/demo/preflight.sh`, `deploy/demo/test-preflight.sh`

**Steps**
- [ ] 3.1 Write `test-preflight.sh`. It puts a fake `docker` (and `ss`/`lsof` as the script uses) on `PATH` per case, controlled by env vars, and asserts exit code and the exact message from spec §4.2 for each check: Docker down, no Compose v2, 5 GiB memory, 14 GiB disk, port 8080 busy, `EGRET_DEMO_PORT=8090` busy, all pass, `EGRET_DEMO_SKIP_PREFLIGHT=1`. Run; red. Paste.
- [ ] 3.2 Implement `preflight.sh` (POSIX bash, no python). Report every failed check, not only the first. Green.
- [ ] 3.3 Edge cases (must be tested): 5.5 GiB passes and 5.4 GiB fails (6 GiB Docker Desktop reports ~5.8); non-numeric or empty MemTotal fails closed; empty DockerRootDir, a DockerRootDir missing on the host, or a failing `df` falls back to `$HOME`; a failing `ss` falls back to `lsof`, then `/dev/tcp`; memory reported in bytes (`docker info` MemTotal) not GiB; Docker data root read from `docker info --format '{{.DockerRootDir}}'`, with `df` on that path; port check works when neither `ss` nor `lsof` exists (falls back to `bash /dev/tcp`); macOS `df -k` output format.
- [ ] 3.4 Mutations ≥ 2 of your own. Commit `feat(demo): preflight checks before the demo starts`.

### Task 4: One demo command

**Files**
- Modify: `justfile` (demo section), `deploy/docker-compose.demo.ghcr.yml` (`egret` → `egret-backend-demo-dbt`), `deploy/docker-compose.demo-dbt.yml` (only what the merged stack needs), `deploy/demo/demo.env` if a var moves
- Create: `deploy/demo/test-justfile-demo.sh`

**Steps**
- [ ] 4.1 Write `test-justfile-demo.sh` using `just --dry-run` / `just --show` and `docker compose … config` (no containers): asserts
  - `demo-up` runs `preflight.sh` first, then compose with `demo.yml + demo.ghcr.yml + demo-dbt.yml`, no `--build`, `EGRET_TAG` = the content of `DEMO_TAG` when no tag is given, and the given tag otherwise;
  - the resolved `egret` image is `ghcr.io/egret-data/egret-backend-demo-dbt:<tag>` and has no `build:`;
  - `demo-up-build` uses `demo.yml + demo-dbt.yml` with `--build`;
  - `demo-down` / `demo-reset` include the dbt file (so dbt volumes go with `reset`);
  - each old name prints `deprecated: use just <new>` and then runs the new one.
  Run; red. Paste.
- [ ] 4.2 Implement; green.
- [ ] 4.3 Negative: a tag with a space or `;` is refused before compose runs; `demo-up` with `EGRET_DEMO_SKIP_PREFLIGHT=1` skips only preflight.
- [ ] 4.4 Mutations ≥ 2. Commit `feat(demo): just demo-up runs the published images with dbt included`.
- [ ] 4.5 **Live check (Lead go-ahead needed, RAM ≥ 12G free):** after Task 2 is on `edge`, run `just demo-up edge` once, open `/readyz`, then `just demo-reset`. Paste timings and `free -g` before/after.

### Task 5: dbt seed creates an environment and a job

**Files**
- Modify: `deploy/demo/seed-dbt.sh`, `deploy/demo/verify-engine.mjs` or create `deploy/demo/verify-dbt.mjs`, `justfile` (`demo-verify-dbt`)

**Steps**
- [ ] 5.1 Write `verify-dbt.mjs` (run against a live demo): asserts project `jaffle-shop`, environment `dev-demo` (catalog `memory`, schema `jaffle_shop`) and job `build-all` exist; triggers the job; polls the run until terminal (timeout 10 min); asserts status `success`. Run against the stack from 4.5 before changing the seed; red (no environment). Paste.
- [ ] 5.2 Extend `seed-dbt.sh` with the existing environment and job endpoints (check the bodies in `frontend/src/api/` generated types, not by guessing); idempotent by name. Change the final line to the spec §4.3 text.
- [ ] 5.3 Green: `just demo-seed` twice (second run creates nothing, prints "exists"), then `just demo-verify-dbt`. Paste.
- [ ] 5.4 Negative: seed run when the environment exists with a different schema leaves it untouched and prints a warning; job run against a stopped Trino reports failure, not a hang (timeout path).
- [ ] 5.5 Mutations ≥ 2. Commit `feat(demo): seed a dbt environment and job for jaffle-shop`. `just demo-reset` at the end.

### Task 6: README, getting-started, first dbt run

**Files**
- Platform: `README.md`, `README.vi.md`, `docs/en/guides/demo-stack.md` (align with new commands; drop the stale `:200` Restart text, KI-213)
- Docs: `platform/get-started/quick-start.md` (now the demo), `platform/contribute/dev-environment.md` (moved from quick-start, redirect), `platform/get-started/run-the-demo-stack.md`, new `platform/get-started/first-dbt-run.md`, new `platform/explore/dbt-studio/connect-your-repo.md`, sidebar, screenshots

**Steps**
- [ ] 6.1 README per spec §4.4. Every command and login string must match Tasks 4–5 exactly (`grep` them against the justfile and the seed's final line; paste the grep).
- [ ] 6.2 Docs pages. `first-dbt-run.md` ends on a green run in Runs. Remove the "Draft" banner and placeholder notes only on pages whose screenshots are now real.
- [ ] 6.3 Screenshots from one demo stack run by the Lead (Task 4.5 stack, reused). Use the docs repo screenshot script; name files per the docs convention.
- [ ] 6.4 Checks: docs build (`npm run build` under MemoryMax=8G) has no broken links; `grep -rn "demo-dbt-up\|37 crates" README* docs/` returns nothing. Paste.
- [ ] 6.5 Commits `docs(readme): one-command demo with dbt` and `docs(get-started): first dbt run`.

### Task 7: Clean-machine timed run (exit bar items 1–2)

Owner: the user or a person new to Egret. A bot run does not count.

- [ ] 7.1 The Lead writes the checklist `docs/en/reviews/2026-12-xx-r4-clean-run.md`: machine, OS, arch, RAM, disk, network; a table of steps with start/end times; the clock starts when the tester runs the first command from the README (after Docker is installed and running) and stops when the dashboard is open and the dbt run shows green; waiting for pulls counts as elapsed but not hands-on, and both are recorded; what was unclear.
- [ ] 7.2 The person follows only the README, on a clean VM, at tag `v0.1.0`.
- [ ] 7.3 Each blocker becomes a fix task here or an issue. Preflight thresholds and README numbers are corrected from the measurement.

### Task 8: Role pages and public roadmap

**Files**
- Platform: `scripts/public-roadmap.mjs`, `scripts/public-roadmap.test.mjs`
- Docs: `platform/start-here/{analyst,data-engineer,governance-admin,business-user,contributor}.md`, `platform/roadmap.md`, sidebar

**Steps**
- [ ] 8.1 Test first (`node --test`): given a fixture roadmap table, output has columns Release, Goal, Status only; drops dates (`2026-…`), `KI-\d+`, `S[1-4]`, `#\d+` and lines containing `internal`; keeps row order; fails loudly if the table header changes. Red, paste.
- [ ] 8.2 Implement; green; mutations ≥ 2.
- [ ] 8.3 Generate `roadmap.md` from `docs/en/plans/2026-12-11-product-roadmap.md`; Lead reviews the output for leaks before commit.
- [ ] 8.4 Five role pages, about 5 tasks each, each task a link to an existing page (no new reference content). Docs build clean.
- [ ] 8.5 Commits `feat(docs): public roadmap generator` and `docs(start-here): a start page per role`.

### Task 9: Contributor guide

**Files**
- Platform: `CONTRIBUTING.md`, new `frontend/README.md`, new `.nvmrc` (`20`), `justfile:194` comment
- Docs: `platform/contribute/{index,testing,architecture,add-a-rest-route}.md`, docs `README.md` (screenshot script section)

**Steps**
- [ ] 9.1 Rewrite CONTRIBUTING's Development section: prerequisites with versions (Rust from `rust-toolchain.toml`, Node 20, Docker, `just`, JDK + Maven for Ranger gates), the full sequence (`cp .env.example .env`, `just up`, `just migrate`, `just init`, `just serve`, frontend `npm ci && npm run dev`), what `just check` runs and roughly how long, and a fast subset (`cargo nextest run -p <crate>`, `npm run test`). Fix the specs path to `docs/en/specs/`. Add "Where to start" (good first issues link).
- [ ] 9.2 Verify each command exists (`just --list`, `jq .scripts frontend/package.json`); paste.
- [ ] 9.3 `justfile:194`: remove the out-of-quota claim. Fill the "PR TBD" KI rows in docs `known-issues.md` from `git log --grep`.
- [ ] 9.4 Docs contribute pages, linking the platform repo docs rather than copying them in full.
- [ ] 9.5 Commits `docs(contributing): working dev setup and where to start`, docs `docs(contribute): contributor section`.

### Task 10: Good-first-issue drafts

- [ ] 10.1 Draft about 15 issues in the scratchpad (`r4-good-first-issues.md`, outside git), each: title, why, files with line numbers, done-when, how to test, size S. Sources: the audit's S items not taken by Tasks 6–9, small FE polish, docs fixes. No KI, permission or security items.
- [ ] 10.2 The Lead sends the drafts to PO; after PO's OK the Lead creates them with labels `good first issue` (+ `docs` / `frontend` / `backend`).

### Task 11: Vietnamese (i18n)

**Files**
- Docs: `docusaurus.config.*` (`i18n.locales: ['en','vi']`), `i18n/vi/docusaurus-plugin-content-docs/current/platform/{get-started,start-here}/…`, a fallback banner component, locale switch

**Steps**
- [ ] 11.1 Enable `vi`; build both locales (MemoryMax=8G); untranslated pages render in English with the banner "Trang này chưa có bản tiếng Việt". Paste the build output.
- [ ] 11.2 Translate get-started and start-here. Commands, paths and UI labels stay in English.
- [ ] 11.3 Check: link checker clean in both locales; page count in `vi` = the planned list. Commit `docs(i18n): Vietnamese getting-started and start pages`.

---

## Kế hoạch dọn dẹp

- **Each bot, at the end of its task:** remove its temp files (fake `PATH` dirs, fixture copies, mutation copies) from the scratchpad; report `df -h /` in "Đã dọn".
- **Worktrees and branches:** each task's worktree `wt/r4-<task>` (platform) or `docs/wt/r4-<task>` (docs). The Lead runs `git worktree remove` + `git worktree prune` and deletes the local branch right after its PR merges. This plan's own worktree `wt/r4-plan` is removed after its PR merges.
- **`node_modules`:** docs tasks use the docs repo's main checkout `node_modules` (stable); never symlink to a worktree that will be removed.
- **Demo stack (Tasks 4.5, 5, 6.3):** one stack at a time, started only with the Lead's go-ahead. End with `just demo-reset` (removes volumes), then remove the demo images by name (`docker image rm` of the `egret-backend-demo*`, frontend and renderer images the stack used; compose labels are not on images, so a label filter removes nothing), and check `free -g` and `df -h /`. Pulled GHCR images are kept until Task 6 screenshots are done, then removed with `docker image rm`.
- **Docusaurus builds:** delete `build/` and `.docusaurus/` in the worktree before removing it.
- **End of R4:** the Lead removes merged `wt/` worktrees, prunes old hashes in the shared `CARGO_TARGET_DIR`, and, only when no CI job is running (runner idle, `pgrep -f nextest` empty), prunes the CI runner's Docker images older than 72 h and its build cache. Check `df -h /` before each assignment; under 200 GB free, clean first.
