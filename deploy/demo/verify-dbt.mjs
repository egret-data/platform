#!/usr/bin/env node
// DEMO ONLY. API check of the dbt seed on the demo stack: as the seeded admin, assert project
// jaffle-shop, environment dev_demo (catalog memory, schema jaffle_shop) and job build_all exist,
// trigger the job, poll the run until terminal (10 minute timeout) and assert status success.
// Prints "OK <step>" per step; exits 1 naming the failing step and reports timeouts instead of
// hanging.
//   DEMO_PORT=18080 node deploy/demo/verify-dbt.mjs
// Env: BASE (else DEMO_URL, else egret.localtest.me on DEMO_PORT), WS (default "default"),
// EGRET_ADMIN_EMAIL / EGRET_ADMIN_PASSWORD (defaults from demo.env), VERIFY_DBT_TIMEOUT_S (default
// 600), VERIFY_DBT_POLL_MS (default 2000).
import fs from "node:fs";
import { fileURLToPath } from "node:url";

const BASE = process.env.BASE ?? process.env.DEMO_URL ?? `http://egret.localtest.me:${process.env.DEMO_PORT ?? "8080"}`;
const EMAIL = process.env.EGRET_ADMIN_EMAIL ?? "admin@egret.local";
const PASSWORD = process.env.EGRET_ADMIN_PASSWORD ?? "Admin12345!";
const WS = process.env.WS ?? "default";
const TIMEOUT_MS = Number(process.env.VERIFY_DBT_TIMEOUT_S ?? 600) * 1000;
const POLL_MS = Number(process.env.VERIFY_DBT_POLL_MS ?? 2000);

const PROJECT_NAME = "jaffle-shop";
const ENVIRONMENT_NAME = "dev_demo";
const TARGET_CATALOG = "memory";
const TARGET_SCHEMA = "jaffle_shop";
const JOB_NAME = "build_all";

export const TERMINAL_RUN_STATUSES = new Set(["success", "error", "cancelled", "timed_out"]);

function formatDuration(ms) {
  return ms % 1000 === 0 ? `${ms / 1000}s` : `${ms}ms`;
}

export async function login(base, email, password, fetchImpl = fetch) {
  const res = await fetchImpl(`${base}/api/auth/login`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email, password }),
  });
  const text = await res.text();
  if (!res.ok) throw new Error(`login failed: ${res.status} ${text.slice(0, 200)}`);
  const setCookies = typeof res.headers.getSetCookie === "function"
    ? res.headers.getSetCookie()
    : (res.headers.get("set-cookie") ? [res.headers.get("set-cookie")] : []);
  const jar = new Map();
  for (const header of setCookies) {
    const first = String(header).split(";")[0];
    const eq = first.indexOf("=");
    if (eq > 0) jar.set(first.slice(0, eq).trim(), first.slice(eq + 1).trim());
  }
  if (!jar.has("egret_csrf")) throw new Error("login response did not set egret_csrf");
  const cookie = [...jar.entries()].map(([k, v]) => `${k}=${v}`).join("; ");
  return { cookie, csrf: jar.get("egret_csrf") };
}

function makeApi(base, auth, fetchImpl = fetch) {
  return async (method, path, body) => {
    const headers = { cookie: auth.cookie };
    if (method !== "GET") {
      headers["x-egret-csrf"] = auth.csrf;
      if (body !== undefined) headers["content-type"] = "application/json";
    }
    const res = await fetchImpl(`${base}${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await res.text();
    if (!res.ok) throw new Error(`${method} ${path} -> ${res.status}: ${text.slice(0, 300)}`);
    return text ? JSON.parse(text) : null;
  };
}

export async function pollRun({
  runId,
  getRun,
  timeoutMs = TIMEOUT_MS,
  intervalMs = POLL_MS,
  now = () => Date.now(),
  sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
}) {
  const deadline = now() + timeoutMs;
  let lastStatus = "unknown";
  for (;;) {
    const run = await getRun(runId);
    lastStatus = run?.status ?? lastStatus;
    if (TERMINAL_RUN_STATUSES.has(lastStatus)) return run;
    const remaining = deadline - now();
    if (remaining <= 0) {
      throw new Error(`run ${runId} did not finish within ${formatDuration(timeoutMs)} (last status: ${lastStatus})`);
    }
    await sleep(Math.min(intervalMs, remaining));
  }
}

export async function verifyDbt({
  base = BASE,
  ws = WS,
  email = EMAIL,
  password = PASSWORD,
  projectName = PROJECT_NAME,
  environmentName = ENVIRONMENT_NAME,
  targetCatalog = TARGET_CATALOG,
  targetSchema = TARGET_SCHEMA,
  jobName = JOB_NAME,
  timeoutMs = TIMEOUT_MS,
  intervalMs = POLL_MS,
  fetchImpl = fetch,
  onStep = (name, ms) => console.log(`OK ${name} (${(ms / 1000).toFixed(1)}s)`),
} = {}) {
  let current = "login";
  const step = async (name, fn) => {
    current = name;
    const started = Date.now();
    const result = await fn();
    onStep(name, Date.now() - started);
    return result;
  };
  const listOf = (value) => (Array.isArray(value) ? value : Array.isArray(value?.items) ? value.items : []);
  try {
    const auth = await step("login", () => login(base, email, password, fetchImpl));
    const api = makeApi(base, auth, fetchImpl);

    const project = await step("project", async () => {
      const found = listOf(await api("GET", `/api/ws/${ws}/dbt/projects`)).find((p) => p.name === projectName);
      if (!found) throw new Error(`dbt project ${projectName} not found`);
      return found;
    });

    const environment = await step("environment", async () => {
      const found = listOf(await api("GET", `/api/ws/${ws}/dbt/projects/${project.id}/environments`))
        .find((e) => e.name === environmentName);
      if (!found) throw new Error(`dbt environment ${environmentName} not found`);
      if (found.target_catalog !== targetCatalog || found.target_schema !== targetSchema) {
        throw new Error(`dbt environment ${environmentName} targets ${found.target_catalog}.${found.target_schema}, expected ${targetCatalog}.${targetSchema}`);
      }
      return found;
    });

    const job = await step("job", async () => {
      const found = listOf(await api("GET", `/api/ws/${ws}/dbt/projects/${project.id}/jobs`))
        .find((j) => j.name === jobName);
      if (!found) throw new Error(`dbt job ${jobName} not found`);
      if (found.environment_id !== environment.id) {
        throw new Error(`dbt job ${jobName} belongs to environment ${found.environment_id}, expected ${environment.id}`);
      }
      return found;
    });

    const run = await step("trigger run", async () => {
      const queued = await api("POST", `/api/ws/${ws}/dbt/projects/${project.id}/jobs/${job.id}/run`, {});
      if (!queued?.id) throw new Error(`job run was not queued: ${JSON.stringify(queued)}`);
      return queued;
    });

    const finished = await step("wait for run", () =>
      pollRun({
        runId: run.id,
        getRun: (id) => api("GET", `/api/ws/${ws}/dbt/projects/${project.id}/runs/${id}`),
        timeoutMs,
        intervalMs,
      }));

    if (finished.status !== "success") {
      const detail = finished.error ? `: ${finished.error}` : "";
      throw new Error(`run ${run.id} ended ${finished.status}${detail}`);
    }
    return { projectId: project.id, environmentId: environment.id, jobId: job.id, run: finished };
  } catch (e) {
    e.step = current;
    throw e;
  }
}

async function main() {
  const result = await verifyDbt();
  console.log(`dbt verify OK: ${BASE}/pipelines/${WS} — run ${result.run.id} ${result.run.status}`);
}

const invokedDirectly = Boolean(process.argv[1])
  && fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url));

if (invokedDirectly) {
  main().catch((e) => {
    console.error(`FAIL ${e.step ?? "verify"}: ${String(e.message).split("\n")[0]}`);
    process.exit(1);
  });
}
