import { describe, expect, it } from "vitest";
import { pickableSecrets, SYSTEM_SECRET_REASON } from "@/lib/systemSecrets";

describe("pickableSecrets", () => {
  it("drops system-managed secrets and keeps the rest in order", () => {
    const secrets = [
      { name: "warehouse-password", system_managed: false },
      { name: "engine-internal-trino", system_managed: true },
      { name: "s3-access-key" },
      { name: "catalog-client-iceberg", system_managed: true },
      { name: "jdbc-password", system_managed: false },
    ];
    expect(pickableSecrets(secrets).map((s) => s.name)).toEqual([
      "warehouse-password",
      "s3-access-key",
      "jdbc-password",
    ]);
  });

  it("keeps every secret when none is system-managed", () => {
    const secrets = [{ name: "b" }, { name: "a", system_managed: false }];
    expect(pickableSecrets(secrets)).toEqual(secrets);
  });

  it("returns an empty list when every secret is system-managed", () => {
    expect(pickableSecrets([{ name: "engine-tls-spark", system_managed: true }])).toEqual([]);
  });
});

describe("SYSTEM_SECRET_REASON", () => {
  it("says egret manages the secret with the engine or catalog that created it", () => {
    expect(SYSTEM_SECRET_REASON).toBe(
      "Managed by egret: it is rotated and deleted with the engine or catalog that created it.",
    );
  });
});
