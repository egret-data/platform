/** In-memory `GET/POST /dbt/pools`, `PATCH/DELETE /dbt/pools/{name}` for the P4.4 pools screen and its tests. */
type Slots = { production: number; staging: number };
export type FakePool = { name: string; description: string | null; slots: Slots; used: Slots; waiting: Slots; pipelines: { project_id: string; name: string }[]; updated_at: string };
export type FakeQueueItem = { run_id: string; project_id: string; pipeline: string; deployment_type: "production" | "staging"; position: number; since: string };
type Reply = { status: number; body?: unknown };

const err = (status: number, code: string, message: string, extra: Record<string, unknown> = {}): Reply => ({ status, body: { error: { code, message }, code, message, ...extra } });
const NAME = /^[a-z][a-z0-9_]{0,40}$/;

export class FakePools {
  pools: FakePool[] = [
    { name: "lake_write", description: "Writes to the lake", slots: { production: 2, staging: 1 }, used: { production: 1, staging: 0 }, waiting: { production: 1, staging: 0 }, pipelines: [{ project_id: "p1", name: "daily_sales" }], updated_at: "2026-12-09T08:00:00Z" },
    { name: "warehouse_heavy", description: null, slots: { production: 1, staging: 1 }, used: { production: 0, staging: 0 }, waiting: { production: 0, staging: 0 }, pipelines: [], updated_at: "2026-12-01T08:00:00Z" },
  ];

  /** Runs holding a slot, and runs queued, by pool name: what `GET /pools/{name}` adds to the list row. */
  holders: Record<string, FakeQueueItem[]> = {
    lake_write: [{ run_id: "r-hold", project_id: "p1", pipeline: "daily_sales", deployment_type: "production", position: 1, since: "2026-12-10T09:40:00Z" }],
  };
  queue: Record<string, FakeQueueItem[]> = {
    lake_write: [{ run_id: "r-waiting", project_id: "p1", pipeline: "daily_sales", deployment_type: "production", position: 1, since: "2026-12-10T09:48:00Z" }],
  };

  handle(method: string, rel: string, b: Record<string, any>, perms: string[]): Reply | null {
    const m = /^\/pools(?:\/([^/]+))?$/.exec(rel);
    if (!m) return null;
    const need = (p: string) => (perms.includes(p) ? null : err(403, "forbidden", `You need the ${p} permission.`));
    const name = m[1];
    if (!name && method === "GET") return need("dbt:read") ?? { status: 200, body: { items: this.pools } };
    if (!name && method === "POST") {
      const d = need("dbt:manage");
      if (d) return d;
      if (!NAME.test(String(b.name ?? ""))) return err(422, "validation_failed", "Name: lower case letters, digits and _, starting with a letter.");
      if (this.pools.some((p) => p.name === b.name)) return err(409, "pool_exists", "A pool with this name exists.");
      if (!slotsOk(b.slots)) return err(422, "slots_invalid", "Slots are 1 to 256.");
      const p: FakePool = { name: b.name, description: b.description ?? null, slots: b.slots, used: { production: 0, staging: 0 }, waiting: { production: 0, staging: 0 }, pipelines: [], updated_at: "2026-12-10T10:00:00Z" };
      this.pools.push(p);
      return { status: 201, body: p };
    }
    const i = this.pools.findIndex((p) => p.name === name);
    if (name && method === "GET") {
      const d = need("dbt:read");
      if (d) return d;
      if (i < 0) return err(404, "pool_not_found", "No such pool.");
      // Who holds and who waits names runs: sent only with `dbt:run:read`, like the real server.
      if (!perms.includes("dbt:run:read")) return { status: 200, body: this.pools[i] };
      return { status: 200, body: { ...this.pools[i], holders: this.holders[name] ?? [], queue: this.queue[name] ?? [] } };
    }
    if (name && method === "PATCH") {
      const d = need("dbt:manage");
      if (d) return d;
      if (i < 0) return err(404, "pool_not_found", "No such pool.");
      if (b.slots != null && !slotsOk(b.slots)) return err(422, "slots_invalid", "Slots are 1 to 256.");
      this.pools[i] = { ...this.pools[i], ...(b.slots ? { slots: b.slots } : {}), ...("description" in b ? { description: b.description } : {}), updated_at: "2026-12-10T10:05:00Z" };
      return { status: 200, body: this.pools[i] };
    }
    if (name && method === "DELETE") {
      const d = need("dbt:manage");
      if (d) return d;
      if (i < 0) return err(404, "pool_not_found", "No such pool.");
      if (this.pools[i].pipelines.length) return err(409, "pool_in_use", "Pipelines still use this pool.", { pipelines: this.pools[i].pipelines });
      this.pools.splice(i, 1);
      return { status: 204 };
    }
    return null;
  }
}

const slotsOk = (s: any) => s && Number.isInteger(s.production) && Number.isInteger(s.staging) && s.production >= 1 && s.staging >= 1 && s.production <= 256 && s.staging <= 256;
