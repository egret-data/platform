# Gaps found while moving projects from Airflow + Cosmos

The migration guide is `platform/explore/dbt-studio/move-from-airflow-cosmos.md` (docs
repository). Each list below records what a hand-written Egret project needed that the guide
does not say. Per-project copies for earlier work stay in `projects/<project>/egret/GUIDE_GAPS.md`.

## `basic_cosmos_dag`

See `projects/basic_cosmos_dag/egret/GUIDE_GAPS.md` (schedule preset/time zone, `start_date` /
`catchup`, `install_deps`, `emit_datasets`, a full-project `dbt.build`, and Cosmos's default
`TestBehavior.AFTER_EACH`).

## `starrocks_jaffle_shop` (G7, second engine)

Checked against the docs repository at
[move-from-airflow-cosmos.md](https://github.com/egret-data/docs/blob/main/platform/explore/dbt-studio/move-from-airflow-cosmos.md)
and
[starrocks-engine.md](https://github.com/egret-data/docs/blob/main/platform/explore/dbt-studio/starrocks-engine.md).

### Missing only in `move-from-airflow-cosmos.md`

- **The setup steps and checklist are written for Trino only.** "Move a project" step 1 says
  "Make the project work on Trino with dbt 1.10" and step 2 says to pick "the Trino engine"; the
  checklist's "engine and dbt version are supported (Trino, dbt 1.10)" likewise names only Trino.
  A StarRocks project instead binds a `starrocks` connection (host and MySQL query port 9030),
  with target catalog `default_catalog` and the StarRocks database as target schema; see
  [Binding a project](https://github.com/egret-data/docs/blob/main/platform/explore/dbt-studio/starrocks-engine.md#binding-a-project)
  in `starrocks-engine.md`, which the guide links only from the concept table.
- **TLS, the certificate pin and the adapter pin are in `starrocks-engine.md`, not in the move
  guide.** [TLS is required](https://github.com/egret-data/docs/blob/main/platform/explore/dbt-studio/starrocks-engine.md#tls-is-required)
  says the connection is always TLS, that `tls_cert` pins the FE certificate, and that
  `verify: false` is refused (demo flag `EGRET_DBT_STARROCKS_ALLOW_INSECURE_TLS=1` only).
  [Known limits](https://github.com/egret-data/docs/blob/main/platform/explore/dbt-studio/starrocks-engine.md#known-limits)
  records that dbt is pinned to `dbt-starrocks` 1.12.3 in the dbt image. Link both from the
  move guide instead of repeating them there.

### Missing in all docs

- **FE TLS keystore (`fe.conf`).** Neither page says how to make an external StarRocks FE's
  query port serve TLS: the FE `fe.conf` needs `ssl_keystore_location` pointing at a PKCS12
  keystore (`keystore.p12`), `ssl_keystore_password` and `ssl_key_password`. Without it dbt's
  OpenID Connect login (`dbt-starrocks` 1.12.3, `openid_token_file`) fails before authentication.
- **`CREATE SECURITY INTEGRATION` for JWT.** No page shows the statement for a self-managed FE:
  `CREATE SECURITY INTEGRATION egret_oidc PROPERTIES("type"="authentication_jwt",
  "jwks_url"=<catalog.public_url>/.well-known/jwks.json, "principal_field"="preferred_username",
  "required_issuer"=<issuer>, "required_audience"="engine")`. The JWT is minted by Egret's
  machine-IdP engine minter (`crates/egret-bin/src/engine_minter.rs`, `"aud": "engine"`).
- **`authentication_chain` frontend setting.** The FE must also run
  `ADMIN SET FRONTEND CONFIG ("authentication_chain"="native,egret_oidc")` so the JWT plugin is
  enabled alongside native logins; no page mentions this setting.
- **JWT user creation and grants on an external FE (gap 3).** `move-from-airflow-cosmos.md` says
  to grant the environment's run-as service account (`svc_dbt_<workspace>_<environment>`) in
  **Governance → Grants**. For a self-managed StarRocks FE Egret never touches the engine, so the
  operator must first create the matching user (`CREATE USER '<principal>'@'%' IDENTIFIED WITH
  authentication_jwt AS '<properties>'`) and grant it catalog/database/table/view rights on the
  target database.
- **Registering a self-managed FE as an external engine (gap 5).** The guide assumes Egret
  created the engine. It does not describe `POST /api/control-plane/engines/external` with
  `type: "starrocks"` and `rangerPluginVersion`, or linking the workspace connection to that
  engine row, which `lib/drive` does before creating the dbt project.
- **Cosmos adapter mapping.** The docs do not state that the Cosmos side must use the same
  StarRocks adapter (`StarrocksUserPasswordProfileMapping` in Cosmos 1.16.0) for results to
  match the Egret run.
- **Docs bug to file (do not edit the docs repo):** `engines-and-ranger.md` line 125 says the
  StarRocks security integration needs `required_audience` `starrocks`, but the minted engine
  token carries `aud "engine"` (`crates/egret-bin/src/engine_minter.rs` line 22). The docs page
  is wrong; the engine and conformance stack use `"engine"`.
