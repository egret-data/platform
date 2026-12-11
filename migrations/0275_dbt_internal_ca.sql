-- #961 mTLS between egret and the dbt session pods: the internal CA that signs the per-session
-- server certificates and egret's own client certificate. The private key is sealed
-- (AES-256-GCM) under `secrets.master_key`, like every typed secret. At most one CA is active;
-- `rotate-ca` retires it (`retired_at`) and inserts the next. A retired CA stays trusted for
-- as long as a certificate it signed can still be alive.
CREATE TABLE dbt.internal_ca (
    id             uuid        PRIMARY KEY,
    cert_pem       text        NOT NULL,
    key_nonce      bytea       NOT NULL,
    key_ciphertext bytea       NOT NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    retired_at     timestamptz
);
CREATE UNIQUE INDEX dbt_internal_ca_one_active ON dbt.internal_ca ((true)) WHERE retired_at IS NULL;
