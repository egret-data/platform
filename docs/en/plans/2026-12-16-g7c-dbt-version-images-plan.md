# G7c: one dbt image per dbt minor — implementation plan

> For agentic workers: follow superpowers `test-driven-development` (red → code → green → commit) task by task,
> and `verification-before-completion` before reporting.

**Goal.** A project or environment can choose `dbt_version` 1.10, 1.11 or 1.12. Sessions and job pods start the
image built for that minor. Today one image (`dbt.pod.image`) serves everything and `SUPPORTED_DBT_VERSIONS = ["1.10"]`
(`crates/egret-dbt/src/validate.rs:9`).

**Source.** R1.5 plan `docs/en/plans/2026-12-13-r1.5-airflow-migration-plan.md` (G7c row 14), issue #1181 item
"G7c", decision D3 in `docs/en/specs/2026-12-15-pipelines-engine-sql-starrocks-design.md`.

## Decisions (settled, do not change)

- **D1 Config.** Keep `dbt.pod.image` as the image for `1.10` (the default). Add two optional fields on
  `DbtPodConfig`: `image_1_11: Option<String>` and `image_1_12: Option<String>` (env
  `EGRET_DBT__POD__IMAGE_1_11`, `EGRET_DBT__POD__IMAGE_1_12`). No map: env keys cannot carry a dot.
  An empty or whitespace value is the same as unset.
- **D2 Supported set is runtime.** Supported minors = `1.10` plus each minor whose image is set. One function
  owns it (e.g. `DbtPodConfig::image_for(minor) -> Option<&str>` and `supported_dbt_versions() -> Vec<&'static str>`).
  `validate::dbt_version` takes the supported list; the constant stays only as the list of minors the code knows
  (`KNOWN_DBT_VERSIONS = ["1.10","1.11","1.12"]`). With `launcher = "subprocess"` (dev) the set is `["1.10"]` only.
- **D3 Who chooses.** Session: the project's `dbt_version`. Job pod (CI, deploy, pipeline `dbt.*` steps, backfill):
  the environment's `dbt_version`; when the environment value is empty (CI path reads it with
  `unwrap_or_default`, `ci.rs` ~line 411) fall back to the project's.
- **D4 No silent fallback.** A stored version whose image is no longer configured is refused at launch with
  error code `dbt_version_unavailable` (HTTP 409, message names the version and the config key). Never start the
  1.10 image for a 1.12 project.
- **D5 Image build.** `dbt-image/Dockerfile` gets `ARG DBT_MINOR=1.10` and copies
  `requirements-${DBT_MINOR}.txt`. `requirements.txt` becomes `requirements-1.10.txt` (content unchanged).
  Each file keeps `dbt-starrocks==1.12.3` and its own `dbt-core`/`dbt-trino` range for that minor. Check PyPI first:
  if a minor cannot resolve both adapters, drop that minor from KNOWN and report it — no image with one adapter.
  `images.yml` builds `egret-dbt` (1.10, unchanged tag) and `egret-dbt-1.11`, `egret-dbt-1.12`.
- **D6 Helm.** `values.yaml` `dbt.pod.image_1_11` / `image_1_12` (default empty = not offered), rendered to the env
  vars next to `EGRET_DBT__POD__IMAGE` in `backend-deployment.yaml`.
- **Out of scope:** FE version picker and an API field listing supported versions (follow-up PR with openapi),
  the subprocess launcher running several minors, StarRocks Studio sessions, any migration (column exists).

## Tasks

1. **Config** (`crates/egret-config/src/lib.rs`, `DbtPodConfig`): fields, `image_for`, `supported_dbt_versions`,
   validation: a set `image_1_1x` must not contain whitespace/newline; config test via env vars.
2. **Validation** (`validate.rs`, callers `projects.rs` create/update, `deploy_api.rs` env create/update ~964/1123):
   pass the runtime list from `DbtState`. Error text lists the supported minors.
3. **Session launch** (`launcher.rs` `LaunchSpec` + `crates/egret-bin/src/dbt_pod_k8s.rs`): add
   `dbt_version` to `LaunchSpec`; k8s launcher uses `image_for`; `dbt_version_unavailable` when `None`.
4. **Job pods** (`crates/egret-bin/src/dbt_job_k8s.rs`, the job spec built in `job_runner.rs`/`ci.rs`/pipeline
   runner): carry the env version (D3) to the executor; same image rule and error. Both containers of the job pod
   (runner and credential holder, lines ~153/179) use the same chosen image.
5. **Image + CI**: D5 files, `images.yml` matrix entries, `dbt-image` unit tests still pass for 1.10;
   `dbt-image/README.md` updated.
6. **Helm**: D6, plus the chart's config test in `egret-config` (the one that greps the template) if it exists.
7. **Docs** (egret-data/docs, own branch `docs/dbt-version-images`): admin config page (new keys), dbt Studio
   project/environment settings (`dbt_version` choices depend on configured images, the 409), remove the
   "single dbt-starrocks version" limit wording where it says G7c will relax it.

## Edge cases that must have tests

- `image_1_11 = ""` / `"  "` → 1.11 not supported; `dbt_version: "1.11"` → 422.
- `dbt_version: "1.12"` accepted only when `image_1_12` set; `"1.9"`, `"1.13"`, `"1.10.2"`, `" 1.10"` refused.
- Project 1.12, environment empty → job uses the 1.12 image; environment 1.11 → job uses 1.11 even if project 1.12.
- Image removed after a project chose 1.12 → session start and job start both answer `dbt_version_unavailable`;
  no pod is created (assert the fake cluster saw no create call).
- Subprocess launcher: only `1.10` accepted even if `image_1_12` is set.
- Both containers of one job pod get the same image.
- Existing 1.10 projects behave exactly as before (same image string as today).

## Mutations to run (report each: caught yes/no, by which test)

M1 `image_for` falls back to `image` for an unknown minor. M2 job uses project version instead of environment.
M3 empty environment version not falling back (empty string passed through). M4 whitespace image counted as set.
M5 credential-holder container keeps `cfg.image`. Plus at least 2 of your own.

## Done when

fmt, clippy (`-D warnings`), nextest for `egret-config`, `egret-dbt`, `egret-bin` green; `dbt-image` unit tests
green; `docker build --build-arg DBT_MINOR=1.12 dbt-image` succeeds and `dbt --version` inside shows core 1.12 with
trino and starrocks plugins (same for 1.11); docs branch builds.
