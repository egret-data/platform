# Airflow A3, wave 3: keys and client, database, chart wiring and listener

> Design: `docs/en/specs/2027-01-01-airflow-a3-managed-airflow-design.md`, tasks 5, 6, 14 and the wiring task 4 left
> over. Names: the table in `2027-01-02-airflow-a3-wave-1-plan.md`. Tests first: red, then green, commit. Nothing is
> visible to users: `airflow.enabled` stays `false`.

**Order.** Side by side. Tasks 5 and 6 start on `feat/airflow-a3-store` and share the crate: task 5 owns
`src/keys.rs` and `src/client.rs`, task 6 owns `src/database.rs`. Both only add a `mod` line to `lib.rs`, and neither
changes the migration, `types.rs` or `openapi.json`. A missing column goes to the Lead first.

## Shared: the token Egret sends to an instance

Fixed by Egret's package in the image (`airflow-image/README.md`, "Egret's package", on `feat/airflow-a3-package`):
ES256 with `kid`; `iss` `egret`, `aud` the instance id, `workspace`, `sub`, `op` (`read` or `operate`), `jti`, `iat`, `nbf`, `exp`;
at most 120 s; public keys as a JWKS file. Task 5 produces it; nobody changes it alone.

## Task 5: keys and Airflow client (Egret Backend, branch `feat/airflow-a3-keys`)

- [ ] **Keys of an instance** (`exec_signing`, `fernet`, `api_secret`): made once, sealed in Egret's secret store, never
  in an answer, log, error or `Debug` output. Repeating the step gives the same keys. Delete removes all but `fernet`.
- [ ] **Egret's own key** (`airflow_api`, no instance): P-256, separate from the key engines trust. `next`, `active`,
  `retired`; the JWKS holds all that may still sign. Rotation in steps, because an instance reads keys at start: publish the
  next key, sign with it only after every running instance has it, then retire the old one. Task 17 builds the route.
- [ ] **Client for `/api/v2`:** base address from namespace and service name only, never from an answer; no redirects, no
  proxy from the environment; time limits; answers cut at a size limit while reading; text fields cut and kept as plain
  text. First calls: health and version. Errors are an enum; the raw body goes to the server log, shortened.
- [ ] **Test against the real package:** a token of this code is accepted by the image of task 3, and refused for another
  instance. Opt-in, skipped with a clear line when the image is absent.

**Edge cases:** two servers create keys at the same time (one set remains); a master key that changed; an answer without
length that never ends; gzip that grows; a redirect to another host; clock 30 s off; a retired key still in the JWKS.

## Task 6: database of an instance (Egret Backend DS 2, branch `feat/airflow-a3-database`)

- [ ] **`managed`:** role and database with the instance id in the name, under an advisory lock, each step repeatable;
  attributes, `CONNECTION LIMIT` and revoked `PUBLIC` rights as in I3. Identifiers and the password are quoted by the
  database or a tested function, never by string building alone; no password in a statement that the server logs, if
  PostgreSQL offers a way (a SCRAM verifier). PostgreSQL 16 and later; older ones are refused with a sentence.
- [ ] **`supplied`:** nothing is created; the same checks run.
- [ ] **Check I3** in both modes: attributes, memberships (direct and through others), owned objects elsewhere, and a real
  login to every database that allows connections. Results: passed, failed with the command that fixes it, not checked.
- [ ] **Keep and delete:** keep takes `LOGIN` away; delete ends connections and drops database and role. Only names that hold
  this instance's id are ever dropped.

**Edge cases:** each forbidden attribute and membership alone; a database created by someone else with our name; a
server that drops the connection in the middle of each step, then the step again; 1,000 databases; a name with quotes in
`pg_database`; `CONNECT` given to `PUBLIC` on another database; the admin account without `CREATEROLE`.
**Tests** run on containers of PostgreSQL 16 and 18 for `managed` and 14 for `supplied`, side by side, small.

## Task 14 and wiring: chart to backend, stores, listener (Egret Backend DS, branch `feat/airflow-a3-wiring` from `feat/airflow-a3-admission`)

- [ ] Merge `feat/airflow-a3-store` and `batch/release-32` first.
- [ ] **Settings:** the chart passes `[airflow]` to the backend as `EGRET_AIRFLOW__*` (names and forms: `crates/egret-config`,
  `AirflowConfig`), only when Airflow is enabled. The administrator URL comes from a Secret, never from a config map.
  A test starts the config loader with exactly what the chart renders.
- [ ] **Bundled stores:** when `database.egress` or `logs.egress` points at the bundled database or object store, their
  ingress policy admits the listed namespaces, on the data port only (5432, 9000), never on the console.
- [ ] **Internal listener** in the backend: its own port 8084, `GET /healthz` only, everything else 404; started
  only when Airflow is enabled; ingress from the listed namespaces only. It shares no router, cookie or session with the
  public API: a test walks the public routes on it and gets 404 for each.

## Review and clean-up

Egret QA reviews tasks 5 and 6 with a security review, and the listener. Two rounds of repair at most. Containers,
volumes, clusters, target folders and temporary images go at the end of each task, by its bot; worktrees by the Lead.
