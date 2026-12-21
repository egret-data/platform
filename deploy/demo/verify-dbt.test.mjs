// Tests for deploy/demo/verify-dbt.mjs: polling, timeout, and the API flow against a stub server.
import test from "node:test";
import assert from "node:assert/strict";
import http from "node:http";
import { pollRun, verifyDbt } from "./verify-dbt.mjs";

const PROJECT = { id: "proj-1", name: "jaffle-shop" };
const ENV = {
  id: "env-1",
  name: "dev_demo",
  target_catalog: "memory",
  target_schema: "jaffle_shop",
};
const JOB = { id: "job-1", name: "build_all", environment_id: "env-1" };

async function startStub(scenario = {}) {
  const requests = [];
  let runCalls = 0;
  const statuses = scenario.runStatuses ?? ["queued", "running", "success"];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => {
      const path = req.url.split("?")[0];
      const body = raw ? JSON.parse(raw) : null;
      if (!path.endsWith("/api/auth/login")) {
        requests.push({ method: req.method, path, body, csrf: req.headers["x-egret-csrf"] ?? "", cookie: req.headers.cookie ?? "" });
      }
      const json = (code, obj, headers = {}) => {
        const payload = JSON.stringify(obj);
        res.writeHead(code, { "content-type": "application/json", ...headers });
        res.end(payload);
      };
      if (req.method === "POST" && path === "/api/auth/login") {
        res.setHeader("set-cookie", [
          "egret_csrf=csrf-123; Path=/; SameSite=Lax",
          "egret_session=sess-456; Path=/; HttpOnly",
        ]);
        return json(200, { ok: true });
      }
      if (req.method === "GET" && path === "/api/ws/default/dbt/projects") {
        return json(200, scenario.projects ?? [PROJECT]);
      }
      if (req.method === "GET" && path === `/api/ws/default/dbt/projects/${PROJECT.id}/environments`) {
        return json(200, scenario.environments ?? [ENV]);
      }
      if (req.method === "GET" && path === `/api/ws/default/dbt/projects/${PROJECT.id}/jobs`) {
        return json(200, scenario.jobs ?? [JOB]);
      }
      if (req.method === "POST" && path === `/api/ws/default/dbt/projects/${PROJECT.id}/jobs/${JOB.id}/run`) {
        if (req.headers["x-egret-csrf"] !== "csrf-123") return json(403, { code: "csrf" });
        if (!(req.headers.cookie ?? "").includes("egret_session=sess-456")) return json(401, { code: "unauthorised" });
        return json(202, { id: "run-1", status: "queued" });
      }
      if (req.method === "GET" && path === `/api/ws/default/dbt/projects/${PROJECT.id}/runs/run-1`) {
        const status = statuses[Math.min(runCalls, statuses.length - 1)];
        runCalls += 1;
        return json(200, { id: "run-1", status, error: status === "error" ? (scenario.runError ?? "dbt failed") : null });
      }
      return json(404, { code: "not_found", path });
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  return {
    base: `http://127.0.0.1:${port}`,
    requests,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

test("pollRun returns a success run after queued and running", async () => {
  const statuses = ["queued", "running", "success"];
  let calls = 0;
  let now = 0;
  const sleeps = [];
  const run = await pollRun({
    runId: "run-1",
    getRun: async () => ({ id: "run-1", status: statuses[calls++] }),
    timeoutMs: 600_000,
    intervalMs: 2_000,
    now: () => now,
    sleep: async (ms) => {
      sleeps.push(ms);
      now += ms;
    },
  });
  assert.equal(run.status, "success");
  assert.equal(calls, 3);
  assert.deepEqual(sleeps, [2_000, 2_000]);
});

test("pollRun times out loudly instead of hanging", async () => {
  let calls = 0;
  let now = 0;
  await assert.rejects(
    () =>
      pollRun({
        runId: "run-1",
        getRun: async () => {
          calls += 1;
          return { id: "run-1", status: "running" };
        },
        timeoutMs: 600_000,
        intervalMs: 2_000,
        now: () => now,
        sleep: async (ms) => {
          now += ms;
        },
      }),
    /did not finish within 600s \(last status: running\)/,
  );
  assert.ok(calls <= 301, `polled ${calls} times; expected at most timeout/interval + 1`);
  assert.equal(now, 600_000);
});

test("pollRun refuses to sleep past the deadline", async () => {
  let now = 0;
  const sleeps = [];
  await assert.rejects(
    () =>
      pollRun({
        runId: "run-1",
        getRun: async () => ({ id: "run-1", status: "queued" }),
        timeoutMs: 50,
        intervalMs: 10_000,
        now: () => now,
        sleep: async (ms) => {
          sleeps.push(ms);
          now += ms;
        },
      }),
    /did not finish within 50ms \(last status: queued\)/,
  );
  assert.deepEqual(sleeps, [50]);
});

test("verifyDbt checks project/environment/job, triggers with CSRF and succeeds", async () => {
  const stub = await startStub();
  try {
    const result = await verifyDbt({
      base: stub.base,
      ws: "default",
      email: "admin@egret.local",
      password: "Admin12345!",
      timeoutMs: 5_000,
      intervalMs: 5,
      fetchImpl: fetch,
      onStep: () => {},
    });
    assert.equal(result.run.status, "success");
    assert.equal(result.projectId, "proj-1");
    assert.equal(result.environmentId, "env-1");
    assert.equal(result.jobId, "job-1");
    const triggered = stub.requests.find((r) => r.method === "POST" && r.path.endsWith("/jobs/job-1/run"));
    assert.ok(triggered, "job run was triggered");
    assert.equal(triggered.csrf, "csrf-123");
    assert.ok(triggered.cookie.includes("egret_session=sess-456"));
    const reads = stub.requests.map((r) => `${r.method} ${r.path}`);
    assert.deepEqual(reads.slice(0, 3), [
      "GET /api/ws/default/dbt/projects",
      "GET /api/ws/default/dbt/projects/proj-1/environments",
      "GET /api/ws/default/dbt/projects/proj-1/jobs",
    ]);
  } finally {
    await stub.close();
  }
});

test("verifyDbt fails loudly when the environment is missing", async () => {
  const stub = await startStub({ environments: [] });
  try {
    await assert.rejects(
      () => verifyDbt({ base: stub.base, timeoutMs: 1_000, intervalMs: 5, fetchImpl: fetch, onStep: () => {} }),
      /dbt environment dev_demo not found/,
    );
    assert.ok(!stub.requests.some((r) => r.method === "POST" && r.path.endsWith("/run")), "must not trigger a run");
  } finally {
    await stub.close();
  }
});

test("verifyDbt fails when the environment targets a different schema", async () => {
  const stub = await startStub({
    environments: [{ ...ENV, target_catalog: "tpch", target_schema: "jaffle_shop" }],
  });
  try {
    await assert.rejects(
      () => verifyDbt({ base: stub.base, timeoutMs: 1_000, intervalMs: 5, fetchImpl: fetch, onStep: () => {} }),
      /targets tpch\.jaffle_shop, expected memory\.jaffle_shop/,
    );
    assert.ok(!stub.requests.some((r) => r.method === "POST" && r.path.endsWith("/run")), "must not trigger a run");
  } finally {
    await stub.close();
  }
});

test("verifyDbt fails when the job is missing", async () => {
  const stub = await startStub({ jobs: [] });
  try {
    await assert.rejects(
      () => verifyDbt({ base: stub.base, timeoutMs: 1_000, intervalMs: 5, fetchImpl: fetch, onStep: () => {} }),
      /dbt job build_all not found/,
    );
  } finally {
    await stub.close();
  }
});

test("verifyDbt reports a failed run with its error", async () => {
  const stub = await startStub({ runStatuses: ["queued", "error"], runError: "model orders failed" });
  try {
    await assert.rejects(
      () => verifyDbt({ base: stub.base, timeoutMs: 5_000, intervalMs: 5, fetchImpl: fetch, onStep: () => {} }),
      /ended error: model orders failed/,
    );
  } finally {
    await stub.close();
  }
});

test("verifyDbt reports a timed_out run with its status", async () => {
  const stub = await startStub({ runStatuses: ["queued", "timed_out"] });
  try {
    await assert.rejects(
      () => verifyDbt({ base: stub.base, timeoutMs: 300, intervalMs: 5, fetchImpl: fetch, onStep: () => {} }),
      /run run-1 ended timed_out/,
    );
  } finally {
    await stub.close();
  }
});

test("verifyDbt reports a cancelled run with its status", async () => {
  const stub = await startStub({ runStatuses: ["queued", "cancelled"] });
  try {
    await assert.rejects(
      () => verifyDbt({ base: stub.base, timeoutMs: 300, intervalMs: 5, fetchImpl: fetch, onStep: () => {} }),
      /run run-1 ended cancelled/,
    );
  } finally {
    await stub.close();
  }
});

test("verifyDbt reports a timeout instead of hanging", async () => {
  const stub = await startStub({ runStatuses: ["running"] });
  try {
    const started = Date.now();
    await assert.rejects(
      () => verifyDbt({ base: stub.base, timeoutMs: 40, intervalMs: 10, fetchImpl: fetch, onStep: () => {} }),
      /did not finish within 40ms \(last status: running\)/,
    );
    assert.ok(Date.now() - started < 2_000, "timeout returned promptly");
  } finally {
    await stub.close();
  }
});
