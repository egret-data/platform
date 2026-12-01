# Workflow Python dependency resolver (pip-only) — package #17d design

**Status:** approved 2026-12-01. Resolver props live in a plugin jar, not the OSS source tree — Task 0
re-measures the jar with `javap` before implementation (see §2.1).
**Roadmap:** egret-workflow Kestra-parity, package **#17** ("runners / languages"), **sub-package
#17d**. The 2026-10-18 roadmap scopes "Python `dependencies:`/uv/`packageManager`/`pythonVersion`"
into #17 (line 90). (Decomposition 2026-12-01: 17a Docker props, 17b Kubernetes WorkingDirectory,
17c outputFiles **[merged]**, **17d this**, 17e runner/targetOS **[in execution]**.)
**Base:** branches off fresh `main`. Independent of 17a/17b (touches `worker/handlers/script.rs`
Python-command assembly + egret-config, not the runner-prop parsing). Task 0 records BASE.

## 1. Goal

Honour the one Python property that carries real user value — **`dependencies`** — by injecting a
`pip install` step, and keep the rest of the Python resolver surface refused with honest, specific
reasons. Today egret refuses all seven Python resolver properties
(`PYTHON_REFUSED`, `scripts/mod.rs:218-226`) with the `#17` placeholder and installs nothing; authors
must bake packages into a custom image or write their own `beforeCommands: pip install …`.

**User decision 2026-12-01 — pip-only, no uv binary download:**

- **Honour `dependencies`** (a list of pip requirement specs) by prepending
  `pip install --index-url <operator config> <specs…>` to the task's `beforeCommands`, installing into
  a writable venv/target under the working directory. No runner change.
- **Keep refused** (each recorded in roadmap §3 with its reason):
  - `uvAutoInstallEnabled`, `uvInstallerVersion`, `uvInstallerSha256` → **§3.1 supply-chain**: egret
    does not download a binary installer into a task.
  - `packageManager`, `pythonVersion` → **§3.2 execution model**: egret is pip-only and pins Python
    via the task image; selecting `uv`/a Python version needs the uv toolchain egret refuses.
  - `dependencyCacheEnabled` → **§3.2 execution model**: one pod/container per attempt, so there is
    no persistent cache location to key.

This is a **census-moving** package for the `dependencies` cell (refused → honoured on the two
`python.*` types); the rest stay refused with reworded messages.

## 2. Measurement

### 2.1 Kestra: resolver definitions are in the plugin jar, not the OSS tree

A grep of the pinned OSS tree (`96893b589`) for `dependencies` / `packageManager` / `pythonVersion` /
`uvAutoInstallEnabled` / `uvInstaller*` / `dependencyCacheEnabled` returns **no hits** — Python is
plugin `plugin-script-python` (version 1.9.8 in the pinned image), a separate repo. egret's earlier
work measured it from the image jar with `javap` (recorded in `worker/handlers/python.rs:56-90`):
classes `AbstractPythonExecScript` (default image `python:3.13-slim`), `PythonEnvironmentManager`
(installs `uv`, holds `uvInstallerVersion` + `uvInstallerSha256`, builds a per-run virtualenv,
interpreter literal `python`), `Script` (`.py` suffix; prepends `true = True\nfalse = False\nnull =
None\n`). The only OSS-visible hook is `AbstractExecScript.beforeCommands`, whose description is *"e.g.
`pip install -r requirements.txt`"* (`AbstractExecScript.java:60`).

**What Task 0 must re-measure with `javap` before writing code** (only the parts #17d honours or must
be faithful to — not the uv internals we refuse):

- The exact type and semantics of **`dependencies`** (confirmed expectation: `Property<List<String>>`
  of pip/requirement specs). This governs the `pip install` argument list.
- Whether Kestra's default install is uv or pip, so the spec can state honestly that egret's pip-only
  `dependencies` is a faithful rendering of the author's intent ("install these packages") even though
  egret does not use uv.

### 2.2 egret today

- `PYTHON_REFUSED` (`scripts/mod.rs:218-226`, on `python.Commands`/`python.Script` only):
  `dependencies, dependencyCacheEnabled, packageManager, pythonVersion, uvAutoInstallEnabled,
  uvInstallerSha256, uvInstallerVersion`.
- Python handling (`worker/handlers/script.rs:285-335`): `python.Script` → the script is written as
  the `main.py` input file and the command becomes `python main.py`; `python.Commands` → the author's
  commands. Default image `python:3.13-slim`. `ENV_DEFAULTS`: `PYTHONUNBUFFERED=true`,
  `PIP_ROOT_USER_ACTION=ignore`, `PIP_DISABLE_PIP_VERSION_CHECK=1`. **No dependency install, no venv.**
  `python.rs:84-90` documents the deliberate omission: *"Porting the resolver means downloading and
  checksumming a binary inside a task, which is a supply-chain decision and not a handler's."* — which
  this package resolves (pip-only, no binary download).
- Injection seam: the handler assembles commands in `script.rs:285-335`, then builds `TaskCommands`;
  `beforeCommands` is already a supported field joined with `set -e` by `TaskCommands::argv` (W4 rule).
  A `pip install` step prepends there — **no runner change**.
- Constraints: the container needs egress to a package index; a writable site (K8s pods run non-root,
  so `pip install --target <WORKING_DIR>/.pydeps` + `PYTHONPATH`, or a venv under the working-dir
  emptyDir); and the gate image allowlist already permits `python:*`.

## 3. Design

### 3.1 Honour `dependencies` via `pip install`

When a `python.*` task carries `dependencies: [spec, …]`, prepend one install step to
`before_commands` (before the author's own beforeCommands), in `script.rs`:

```
pip install --index-url <config.python_index_url> --target "$WORKING_DIR/.pydeps" <spec…>
```

and ensure `PYTHONPATH` includes `$WORKING_DIR/.pydeps` (extend the existing env defaults). Rationale
for `--target` over a venv: it works identically on Docker and K8s, needs no `python -m venv` round
trip, and writes inside the already-writable working-dir volume (non-root safe on K8s). Task 0
confirms `--target`+`PYTHONPATH` is sound for both `python.Script` (`python main.py`) and
`python.Commands`. Each spec is validated (no shell metacharacters / option injection — specs are
passed as separate argv items, never concatenated into the shell string; reuse the existing
command-safety conventions).

### 3.2 Operator-config index (user decision 2026-12-01)

Add an egret-config key **`workflow.python_index_url`**, default `https://pypi.org/simple`. The
operator may point it at an internal mirror. `pip install` always passes `--index-url <that value>`.
This keeps egress controllable and is the only new config. (Document that the task's network must
reach that index — on K8s the task namespace's NetworkPolicy must allow it; this is an operator
concern, flagged in docs, not enforced by #17d.)

### 3.3 Keep refused, reworded

| Property | Class | Message (→ roadmap §3) |
|---|---|---|
| `uvAutoInstallEnabled`, `uvInstallerVersion`, `uvInstallerSha256` | §3.1 supply-chain | "egret does not download a package-manager binary into a task; use `dependencies` (pip) instead" |
| `packageManager` | §3.2 model | "egret installs `dependencies` with pip only; `uv` is not available" |
| `pythonVersion` | §3.2 model | "egret pins Python via the task image (`containerImage`); selecting a version needs uv, which egret does not run" |
| `dependencyCacheEnabled` | §3.2 model | "egret runs one container per attempt; there is no persistent dependency cache to enable" |

Each is added to roadmap §3 with its reason; the parse refusal changes from `(roadmap package #17)`
to the kept-design message naming §3.1/§3.2.

### 3.4 Census

`dependencies` moves **refused → honoured** on the two `python.*` rows (`python.Commands`,
`python.Script`). The other six stay refused (message-only change, no cell move). Task N regenerates
`property-treatment.json` and recounts the README (expect +2 honoured / −2 refused), per the #16
census lesson (recount from the file, do not hand-adjust).

## 4. Decisions made

1. **pip-only**: honour `dependencies` via `pip install`; keep `uv*`/`packageManager`/`pythonVersion`/
   `dependencyCacheEnabled` refused. (user, 2026-12-01)
2. **New operator config `workflow.python_index_url`**, default PyPI; `pip install --index-url` always
   uses it. (user, 2026-12-01)
3. Install target = `$WORKING_DIR/.pydeps` via `--target` + `PYTHONPATH` (non-root safe, runner-agnostic).
4. Refused reasons recorded in roadmap §3 (§3.1 supply-chain / §3.2 model).

## 5. Out of scope / known limitations

- **No `uv`, no `pythonVersion` switching** — the task image's Python is authoritative; refused by
  design, not deferred.
- **No dependency cache** — one container per attempt; `dependencyCacheEnabled` refused.
- **Network egress to the index is the operator's responsibility** (NetworkPolicy on K8s); #17d does
  not open or enforce it.
- **Docs:** `dependencies` honouring + the new config key are user-visible; the bilingual
  `egret-data/docs` update is owed as the combined #17 follow-up docs PR.

## 6. Task outline (for the plan)

- **T0 measure (`javap`):** confirm `dependencies` shape + that pip-only is a faithful render; confirm
  `--target`+`PYTHONPATH` works for both python types; the egret-config shape for
  `workflow.python_index_url`; the census baseline for the two python rows; BASE.
- **T1 honour `dependencies`:** move it to `PYTHON_IMPLEMENTED`; build the `pip install` prepend with
  argv-safe specs + `--index-url` from config + `PYTHONPATH`; config key; tests (install step shape,
  arg-safety, both python types, empty/`null` list).
- **T2 kept-design refusals:** rework the six refusals into §3.1/§3.2 messages; update roadmap §3;
  grep `tests/` for the old `#17` Python messages (the #17c scoped-bar lesson); tests per class.
- **T3 census reconcile:** regenerate `property-treatment.json`; recount README (+2/−2); full gate set.
