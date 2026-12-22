# Egret Frontend

React 19 + TypeScript + Vite web app for Egret Platform. The backend lives at the repository root
(`just serve` on `:8080`); the Vite dev server proxies `/api` to it.

## Setup

Node.js 20 (see `.nvmrc` at the repository root).

```bash
npm ci
docker compose -f ../deploy/docker-compose.dev.yml stop frontend   # only if `just up` is running
npm run dev        # http://localhost:5173
```

`just up` also starts a `frontend` container (nginx serving a production build) on port 5173. Stop it
before `npm run dev`; if you leave it running, Vite moves to http://localhost:5174.

## Gates

Run before opening a PR (the same list as [`AGENTS.md`](AGENTS.md)):

```bash
npm run lint
npx tsc -b
npm run test
npm run build
```

Bundle tests assert the built `dist/`; run the ones your change touches (CI runs these too):

```bash
npm run test:bundle            # ECharts label layout
npm run test:bundle:xlsx       # .xlsx writer chunk
npm run test:bundle:csp        # built index.html under the CSP
npm run test:bundle:monaco     # Monaco stays out of the entry chunk
npm run test:bundle:workflows
npm run test:bundle:dbt
npm run test:bundle:governance-data
npm run test:bundle:governance-people
npm run test:bundle:governance-service-accounts
npm run test:bundle:governance-overview
npm run test:bundle:governance-engines
npm run test:bundle:governance-classification
```

`npm run test:e2e` runs the Playwright specs in `tests/e2e/` against a running local stack
(`tests/e2e/README.md` lists the prerequisites); it is not part of the Vitest suite or the CI frontend job.

## API client

`npm run gen:api` regenerates the orval client from the committed `../openapi.json`. It also runs the
path-parameter encoding codemod and writes `src/api/generated.digest.json`. Never edit `src/api/generated/`
by hand and never run bare `orval`.

CI's frontend job runs `npm run gen:api` and fails if `src/api/generated` drifted from `openapi.json`;
`crates/egret-server`'s `committed_openapi_json_is_current` and
`generated_client_was_emitted_from_the_committed_spec` tests check the same chain locally. After a backend
route or schema change, regenerate the spec (`cargo run -p egret-bin -- openapi > openapi.json`) and then run
`npm run gen:api` (see [`../CONTRIBUTING.md`](../CONTRIBUTING.md)).

## Rules and docs

- [`AGENTS.md`](AGENTS.md) — gate commands and agent rules.
- [`../docs/en/frontend-rules.md`](../docs/en/frontend-rules.md) — MUST rules and the reviewer checklist.
