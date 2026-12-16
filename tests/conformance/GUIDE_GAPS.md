# Gaps found while moving projects from Airflow + Cosmos

The migration guide is `platform/explore/dbt-studio/move-from-airflow-cosmos.md` (docs
repository). Each list below records what a hand-written Egret project needed that the guide
does not say. Per-project copies for earlier work stay in `projects/<project>/egret/GUIDE_GAPS.md`.

## `basic_cosmos_dag`

See `projects/basic_cosmos_dag/egret/GUIDE_GAPS.md` (schedule preset/time zone, `start_date` /
`catchup`, `install_deps`, `emit_datasets`, a full-project `dbt.build`, and Cosmos's default
`TestBehavior.AFTER_EACH`).

## `starrocks_jaffle_shop` (G7, second engine)

1. **The guide's setup steps are written for Trino only.** "Move a project" step 1 says "Make
   the project work on Trino with dbt 1.10" and step 2 says to pick "the Trino engine"; the
   concept table says `ProfileConfig` on StarRocks is Available, but the guide never shows how to
   create the project/environment for StarRocks: the connection's engine is `starrocks` (host
   and MySQL query port 9030), the environment target catalog is `default_catalog`, the target
   schema is the StarRocks database, and the project's development catalog is `default_catalog`.
   The checklist's "engine and dbt version are supported (Trino, dbt 1.10)" likewise still names
   only Trino.
2. **StarRocks TLS and JWT prerequisites are not in the guide.** dbt's StarRocks adapter
   (`dbt-starrocks` 1.12.3) logs in with the run-as principal's short-lived JWT through the
   MySQL `authentication_openid_connect_client` plugin, which refuses a plaintext connection.
   The guide does not say that the FE's query port must serve TLS (keystore configured in
   `fe.conf`), that the connection must pin the FE certificate (`tls_cert`; `verify: false` is
   refused unless the demo flag is set), or that a StarRocks engine needs a `an authentication_jwt`
   security integration whose `jwks_url` / `required_issuer` are reachable by the FE and match
   Egret's machine IdP (`<catalog.public_url>/.well-known/jwks.json` and the issuer, with
   `required_audience "engine"` and `principal_field "preferred_username"`), plus the
   `authentication_chain` frontend setting `native,egret_oidc`.
3. **The run-as principal needs a StarRocks user with JWT auth and grants.** The guide says the
   environment's run-as service account (`svc_dbt_<workspace>_<environment>`) is granted rights
   "in Governance → Grants"; for StarRocks the guide does not say that the FE must already have a
   matching user (`CREATE USER ... IDENTIFIED WITH authentication_jwt AS '{...}'`) and database /
   table / view grants for the target database. For an external (self-started) StarRocks engine
   Egret never touches the FE, so the operator has to create those; for an engine Egret
   provisions, Egret bootstraps the integration and service accounts.
4. **`dbt-starrocks` version pin.** The guide's G7 row says StarRocks is available for CI,
   preview and data diff, but does not state that StarRocks projects pin `dbt-starrocks==1.12.3`
   (the only release with `openid_token_file`), or that the Cosmos side must use the same adapter
   (`StarrocksUserPasswordProfileMapping` in Cosmos 1.16.0) for the results to match.
5. **Where the engine row comes from for a self-managed StarRocks.** The guide assumes Egret
   created the engine; it does not describe registering an existing StarRocks FE as an external
   engine (`POST /api/control-plane/engines/external`, `type: starrocks`, `rangerPluginVersion`)
   and linking the workspace connection to it, which is what the conformance stack's
   `lib/drive` does before creating the dbt project.
