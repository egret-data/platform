# Contributing to Egret Platform

Thanks for your interest in contributing! This document describes how we work.

## Workflow

1. **Open an issue first** for any non-trivial change (feature, design change, bug) and discuss the approach.
   Larger features need a design document under [`docs/en/specs/`](docs/en/specs/) reviewed in a pull request
   before implementation starts.
2. **Fork and branch.** Use a descriptive prefix: `feat/`, `fix/`, `docs/`, `chore/`, `refactor/`, `test/`.
3. **Keep pull requests focused.** One logical change per PR. Reference the issue in the PR description with
   `Closes #<number>` (not in individual commit messages).
4. **Pass CI.** Formatting, lints, tests and the secret scan must pass.
5. **Review.** At least one maintainer approval is required. PRs are squash-merged.

## Where to start

- Browse issues labelled
  [`good first issue`](https://github.com/egret-data/platform/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22):
  each has file pointers and a done-when. [`help wanted`](https://github.com/egret-data/platform/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22)
  issues are the next step up.
- Small documentation fixes under `docs/` and `frontend/` polish are also welcome as a first PR.
- For anything not covered by an existing issue, open an issue with the bug report or feature request
  template first (blank issues are disabled).

## Documentation is part of the feature

A PR that changes anything a user can see or configure — a feature, a UI screen, an API, a config key,
a permission, a CLI/`just` command — **must include the matching documentation**:

- User docs live in [egret-data/docs](https://github.com/egret-data/docs) (Platform section). Open the
  docs PR alongside the code PR and link it in the PR description.
- UI changes include updated screenshots (follow the screenshot steps in the
  [docs repo README](https://github.com/egret-data/docs#screenshots)).
- Internal-only changes (refactors, tests, CI) tick "not applicable" in the PR checklist.
- Reviewers block merge when a user-visible change has no docs.

English is canonical; the Vietnamese reference (`*.vi.md`) may follow in a later PR.

## Commit messages

We follow [Conventional Commits](https://www.conventionalcommits.org/):

```text
feat(workflow): add backfill for scheduled flows
fix(authz): deny when the principal has no workspace
docs: describe engine provisioning
```

## Development

### Prerequisites

| Tool | Version / note |
|---|---|
| Rust | Stable with `rustfmt` and `clippy`, pinned by [`rust-toolchain.toml`](rust-toolchain.toml); `rustup` installs it on the first `cargo` command. |
| Node.js | 20 — the CI frontend job runs Node 20 (`.github/workflows/ci.yml`); see [`.nvmrc`](.nvmrc). |
| Docker | Docker Engine or Docker Desktop with Compose v2 (`docker compose`, not `docker-compose`). |
| [`just`](https://github.com/casey/just) | Runs the recipes below; `just --list` shows all of them. |
| JDK + Maven | Needed by the Ranger gates at the end of `just check` (JDK 11+ and Maven; the first run pulls the 2.8.0 and 2.9.0 jars from Maven Central into `~/.m2`). See [`tests/ranger/README.md`](tests/ranger/README.md). |
| Valkey | `just check` expects a Redis-protocol server on port 6399 for the shared-store suite; `just up` starts `valkey/valkey:8` there. Without Docker, install Valkey and run `valkey-server --port 6399`. |

### Full setup

```bash
cp .env.example .env     # public dev defaults — never reuse the secret key or master key outside local development
just up                  # local dependencies: Postgres 5432, RustFS 9000, Valkey 6399, Trino 8090, StarRocks 9030, Keycloak 8081, frontend 5173
just migrate             # apply the database migrations
just init                # create the first administrator and the default workspace
just serve               # run the server on http://localhost:8080
```

`just init` prints the generated `admin@egret.local` password once. To choose the credentials yourself, set
`EGRET_ADMIN_EMAIL` and `EGRET_ADMIN_PASSWORD` before running it.

In a second terminal, run the web app:

```bash
docker compose -f deploy/docker-compose.dev.yml stop frontend   # free port 5173 if `just up` is running
cd frontend
npm ci
npm run dev              # http://localhost:5173, proxies /api to the server
```

`just up` also starts a `frontend` container (nginx serving a production build) on port 5173. Stop it
before `npm run dev`, as shown above; if you leave it running, Vite moves to http://localhost:5174.

`just` loads `.env` into every recipe (`justfile` has `set dotenv-load := true`). A direct
`cargo run -p egret-bin -- ...` does not read `.env`; export the variables first (`set -a; source .env; set +a`).

### What `just check` runs

`just check` is the full local pre-merge gate. In order it runs:

1. `./deploy/prune-target.sh` — caps `target/debug/deps/` (fast, avoids slow test-binary startup after a big build).
2. `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
3. `just test-shipping-resolution` — `egret-workflow` and `egret-bin` compiled under the feature set the binary ships.
4. `cargo test --workspace` against `postgres://egret:egret@localhost:5432/egret_test` and
   `redis://127.0.0.1:6399`, with `EGRET_ALLOW_ENGINE_SKIP=1` and `EGRET_ALLOW_DOCKER_SKIP=1` (StarRocks and
   Docker-daemon suites are skipped; the database-gated and shared-store suites run).
5. `just test-golden` — the golden compile corpus.
6. `just test-ranger-gates` — the two gates against real Apache Ranger 2.8.0 and 2.9.0 jars through Maven
   (about 2–3 minutes after the jars are cached; a machine with no JDK or Maven fails here by design).

It does **not** run the frontend. Run the frontend gates in `frontend/` separately (see
[`frontend/README.md`](frontend/README.md) and [`frontend/AGENTS.md`](frontend/AGENTS.md)).

A cold run includes a full workspace compile, so expect tens of minutes on a laptop; the workspace suite then runs
all database-gated tests (the `egret-dataapi` crate alone measured 283 s in
[`docs/en/testing/db-gated-tests.md`](docs/en/testing/db-gated-tests.md)), and the Ranger gates add 2–3 minutes.
Use the focused commands below while iterating.

### Faster inner loop

- One crate: `DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test cargo nextest run -p <crate>` (or
  `cargo test -p <crate>`). Install `cargo-nextest` once with `cargo install cargo-nextest --locked`; the
  repository's `.config/nextest.toml` is used and CI runs the same runner.
- Shared-store suite: `just test-dataapi-shared-store` (needs `just up` for Valkey on 6399).
- Formatting and lint on one crate: `cargo fmt --all -- --check` and
  `cargo clippy -p <crate> --all-targets -- -D warnings`.
- Frontend: `cd frontend && npm run test` and `npx tsc -b`; the full gate list is in
  [`frontend/AGENTS.md`](frontend/AGENTS.md).
- Tests that need a database panic rather than silently skipping when `DATABASE_URL` is missing unless you
  explicitly set `EGRET_ALLOW_DB_SKIP=1`; read
  [`docs/en/testing/db-gated-tests.md`](docs/en/testing/db-gated-tests.md) before pointing tests at a database.
  Do not run bare `cargo test --workspace` with `.env` loaded: `.env` points `DATABASE_URL` at the dev database
  `egret`, while the `just` test recipes override it with `egret_test`.

Run `just --list` for the other recipes (kind deployment, demo stack and demo data, DB-gated live suites).
Architecture: [`docs/en/architecture/platform-overview.md`](docs/en/architecture/platform-overview.md).

## Code guidelines

- Write tests for new features and bug fixes (Arrange / Act / Assert).
- Follow existing patterns; prefer readability over cleverness. Frontend work follows
  [`docs/en/frontend-rules.md`](docs/en/frontend-rules.md).
- Fail fast with specific, contextual errors.
- Never commit secrets or credentials; `gitleaks` runs in CI.
- Label Markdown code fences with a language identifier.

## License

By contributing, you agree that your contributions will be licensed under the [Apache License 2.0](LICENSE).
