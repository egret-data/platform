-- Signing keys: the private key is sealed with the master key, and a key set can
-- rotate. `signs_from` is when a key starts signing (a new key is published
-- first, so that engines have read it); `publish_until` is when a replaced
-- public key leaves the key set.
ALTER TABLE catalog.oidc_signing_keys
    ALTER COLUMN private_pem DROP NOT NULL,
    ADD COLUMN private_nonce bytea,
    ADD COLUMN private_ciphertext bytea,
    ADD COLUMN signs_from timestamptz NOT NULL DEFAULT now(),
    ADD COLUMN publish_until timestamptz,
    ADD CONSTRAINT oidc_signing_keys_sealed_pair
        CHECK ((private_nonce IS NULL) = (private_ciphertext IS NULL));
