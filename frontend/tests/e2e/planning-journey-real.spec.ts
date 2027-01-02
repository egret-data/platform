import { test, expect as baseExpect, type Browser, type BrowserContext, type Locator, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { csrf, loginLocalAdmin } from "./helpers";

const expect = baseExpect.configure({ timeout: 60_000 });

/**
 * One change followed from an issue to production and back, in the browser, against the REAL demo
 * stack (server, Postgres and the Git host stub). Opt-in: EGRET_E2E_PLANNING_JOURNEY=1.
 *
 *   EGRET_E2E_DBT_PROJECT     the demo project `jaffle-shop` (deploy/demo/seed-dbt.sh)
 *   EGRET_E2E_GIT_STUB_URL    the stub's http port as the host reaches it (publish githost-stub:8099)
 *   EGRET_E2E_PG_CONTAINER    the stack's Postgres container
 *   EGRET_E2E_BASE_URL        the stack's address, e.g. http://egret.localtest.me:18080
 *   EGRET_E2E_SHOTS           optional: a folder for the pictures of the screens (scale factor 2)
 *
 * SQL is used only for people, roles and the CI result. Nothing is written into the delivery tables.
 */
const ENABLED = process.env.EGRET_E2E_PLANNING_JOURNEY === "1";
const PID = process.env.EGRET_E2E_DBT_PROJECT ?? "";
const STUB = (process.env.EGRET_E2E_GIT_STUB_URL ?? "http://127.0.0.1:18099").replace(/\/+$/, "");
const WS = process.env.EGRET_E2E_WORKSPACE ?? "default";
const PG = process.env.EGRET_E2E_PG_CONTAINER ?? "egret-demo-postgres-1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "";
const RUN = process.env.EGRET_E2E_RUN_ID ?? `${Date.now()}`;
const STAGING = "dev_demo";
const PROD = "prod";
const USER_PASSWORD = "Reviewer12345!";
/** A release made up to ten minutes before a merge is read again five minutes after it, and until
 *  then its deployment page only says that Egret is reading. */
const CONTENTS = { timeout: 420_000 };
const REVIEWER = "journey-approver@egret.local";
const READER = "journey-reader@egret.local";

/** Argon2id hash of `Reviewer12345!`, the local test-user password (deploy/seed-dbt-demo.sql). */
const USER_HASH =
  "$argon2id$v=19$m=65536,t=3,p=4$ayQzhcoHItVFstA4rewKow$cweZDMO1GoPqD7YcXiJ7qj1wFNO+YvoUmIXSH8OHzI8";

function sql(query: string): string {
  return execFileSync("docker", ["exec", PG, "psql", "-U", "egret", "-d", "egret", "-v", "ON_ERROR_STOP=1", "-At", "-c", query])
    .toString()
    .trim();
}

async function call<T>(page: Page, method: string, path: string, data?: unknown): Promise<T> {
  const headers = await csrf(page.context());
  const res = await page.request.fetch(`/api/ws/${WS}${path}`, { method, data, headers });
  const text = await res.text();
  expect(res.ok(), `${method} ${path}: ${res.status()} ${text}`).toBe(true);
  return (text ? JSON.parse(text) : {}) as T;
}

/** The reader's role is made through the API: a role written by SQL has no compiled policy and
 *  grants nothing. */
async function seedReaderRole(page: Page): Promise<void> {
  if (sql("SELECT 1 FROM roles WHERE scope = 'workspace' AND name = 'journey_reader'")) return;
  const headers = await csrf(page.context());
  const made = await page.request.post("/api/control-plane/access/roles", {
    data: { scope: "workspace", name: "journey_reader", description: "issues and pull requests, no environments" },
    headers,
  });
  expect(made.ok(), await made.text()).toBe(true);
  const { id } = (await made.json()) as { id: string };
  const set = await page.request.put(`/api/control-plane/access/roles/${id}/permissions`, {
    data: { permissions: ["dbt:read", "dbt:plan:read", "dbt:cr:read"] },
    headers,
  });
  expect(set.ok(), await set.text()).toBe(true);
}

/** The approver and a reader without `dbt:environment:read`. */
function seedPeople(): void {
  sql(`
    INSERT INTO users (provider, email, name, password_hash) VALUES
      ('local', '${REVIEWER}', 'Journey Approver', '${USER_HASH}'),
      ('local', '${READER}', 'Journey Reader', '${USER_HASH}')
    ON CONFLICT (email) DO UPDATE SET status = 'active';
    INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id, granted_by)
    SELECT 'user', u.id, r.id, 'workspace', w.id, u.id
    FROM (VALUES ('${REVIEWER}', 'ws_admin'), ('${READER}', 'journey_reader')) m(email, role)
    JOIN users u ON u.email = m.email
    JOIN roles r ON r.scope = 'workspace' AND r.name = m.role
    JOIN workspaces w ON w.slug = '${WS}'
    ON CONFLICT DO NOTHING;
  `);
}

/** Deletes the two people, so no account with the known password stays; their approvals go with
 *  them. Where the server keeps a person for what they own (409), it disables the account instead. */
async function removePeople(page: Page): Promise<void> {
  const ids = sql(`SELECT id FROM users WHERE email IN ('${REVIEWER}', '${READER}')`).split("\n").filter(Boolean);
  const headers = await csrf(page.context());
  for (const id of ids) {
    const res = await page.request.delete(`/api/control-plane/users/${id}`, { headers });
    if (res.status() === 409) {
      const off = await page.request.patch(`/api/control-plane/users/${id}`, { data: { status: "disabled" }, headers });
      expect(off.ok(), `disable user ${id}: ${off.status()} ${await off.text()}`).toBe(true);
    } else {
      expect(res.ok(), `delete user ${id}: ${res.status()} ${await res.text()}`).toBe(true);
    }
  }
}

/** A passed CI run with the required checks, for the pull request's present head. */
function seedCi(number: number): void {
  // CI keeps the baseline release's manifest; these commits change no model, so the head's is the
  // same and the change is minor.
  const manifest = `convert_to('{"nodes":{},"sources":{}}', 'UTF8')`;
  const baseline = sql(`
    SELECT id FROM dbt.releases WHERE project_id = '${PID}' ORDER BY number LIMIT 1
  `);
  sql(`
    INSERT INTO dbt.release_manifests (project_id, release_id, content)
    VALUES ('${PID}', '${baseline}', ${manifest}) ON CONFLICT (release_id) DO NOTHING
  `);
  const run = sql(`
    INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, schema_name, baseline_release_id)
    SELECT c.project_id, c.id, c.head_sha, 'push', 'passed', 'ci_journey_${RUN.slice(-8)}_${number}', '${baseline}'
    FROM dbt.change_requests c WHERE c.project_id = '${PID}' AND c.number = ${number}
    RETURNING id
  `).split("\n")[0]!;
  for (const name of ["parse", "lint", "slim-build", "tests"]) {
    sql(`INSERT INTO dbt.ci_checks (run_id, name, status) VALUES ('${run}', '${name}', 'passed')`);
  }
  sql(`INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ('${run}', 'manifest.json', ${manifest})`);
}

/** Commit one small file to a branch of the stub's repository and push it, creating the branch if asked. */
function pushCommit(
  repo: string,
  branch: string,
  fresh: boolean,
  file = `notes/${branch.replace(/[^a-z0-9-]/gi, "-")}.md`,
  content = `${branch}\n`,
): void {
  const dir = mkdtempSync(join(tmpdir(), "journey-branch-"));
  const env = { ...process.env, GIT_TERMINAL_PROMPT: "0", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
  const git = (...args: string[]) => execFileSync("git", args, { cwd: dir, env });
  try {
    execFileSync("git", ["clone", "-q", `${STUB}/${repo}.git`, dir], { env });
    if (fresh) git("checkout", "-q", "-b", branch);
    else git("checkout", "-q", branch);
    mkdirSync(dirname(join(dir, file)), { recursive: true });
    writeFileSync(join(dir, file), content);
    git("add", "-A");
    git("-c", "user.name=e2e", "-c", "user.email=e2e@egret.local", "commit", "-q", "-m", `e2e: ${branch}`);
    git("push", "-q", "origin", branch);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

async function signInAs(browser: Browser, base: string, email: string): Promise<Page> {
  const context = await browser.newContext({ baseURL: base, viewport: { width: 1280, height: 900 } });
  const page = await context.newPage();
  const res = await page.request.post("/api/auth/login", { data: { email, password: USER_PASSWORD } });
  expect(res.ok(), await res.text()).toBe(true);
  return page;
}

/** No page error, and no request that leaves the stack. */
function watch(context: BrowserContext, base: () => string, problems: string[]): void {
  context.on("request", (r) => {
    const u = new URL(r.url());
    if (u.protocol.startsWith("http") && base() && u.origin !== base()) problems.push(`request to ${u.origin}`);
  });
  context.on("weberror", (e) => problems.push(`page error: ${e.error().message}`));
}

interface Env {
  id: string;
  name: string;
  release_id: string | null;
  promotion_policy: Record<string, unknown>;
}
interface Release {
  id: string;
  label: string;
  sha: string;
}
interface Deployment {
  id: string;
  status: string;
}

test.describe("an issue followed from plan to production", () => {
  test.skip(!ENABLED || !PID, "opt-in: EGRET_E2E_PLANNING_JOURNEY=1 and EGRET_E2E_DBT_PROJECT=<project id>");
  test.setTimeout(2_400_000);
  test.use({ viewport: { width: 1280, height: 900 }, deviceScaleFactor: SHOTS ? 2 : 1, actionTimeout: 30_000, navigationTimeout: 30_000 });

  // After a failure too. `page` is still the admin's, signed in.
  test.afterEach(async ({ page }) => {
    if (ENABLED && PID) await removePeople(page);
  });

  test("issue, branch, pull request, merge, release, staging, production, revert, rollback", async ({ page, browser, context }) => {
    const problems: string[] = [];
    let base = "";
    watch(context, () => base, problems);
    await loginLocalAdmin(page);
    base = new URL(page.url()).origin;
    await seedReaderRole(page);
    seedPeople();

    const project = await call<{ repo_url: string }>(page, "GET", `/dbt/projects/${PID}`);
    const repo = new URL(project.repo_url).pathname.replace(/^\/+/, "").replace(/\.git$/, "");
    const stubRef = async (ref: string) => {
      const res = await page.request.get(`${STUB}/repos/${repo}/git/ref/heads/${ref}`, { headers: { Authorization: "Bearer stub-token" } });
      expect(res.ok(), await res.text()).toBe(true);
      return ((await res.json()) as { object: { sha: string } }).object.sha;
    };

    const approver = await signInAs(browser, base, REVIEWER);
    watch(approver.context(), () => base, problems);

    const shot = async (name: string, target: Locator | Page = page) => {
      if (!SHOTS) return;
      mkdirSync(SHOTS, { recursive: true });
      await target.screenshot({ path: join(SHOTS, `${name}.png`) });
    };

    // ── Setup: both environments run the present main ────────────────────────────────────────
    const envs = () => call<Env[] | { items: Env[] }>(page, "GET", `/dbt/projects/${PID}/environments`).then((r) => (Array.isArray(r) ? r : r.items));
    if (!(await envs()).some((e) => e.name === PROD)) {
      await call(page, "POST", `/dbt/projects/${PID}/environments`, {
        name: PROD,
        deployment_type: "production",
        target_catalog: "memory",
        target_schema: "jaffle_prod",
      });
    }
    for (const env of await envs()) {
      if (env.name !== PROD && env.name !== STAGING) continue;
      await call(page, "PATCH", `/dbt/projects/${PID}/environments/${env.id}/promotion-policy`, {
        ...env.promotion_policy,
        mode: "manual",
        source_env: null,
        required_approvals: env.name === PROD ? 1 : 0,
        wait_minutes: 0,
        freeze_windows: [],
      });
    }
    const releases = () => call<{ items: Release[] }>(page, "GET", `/dbt/projects/${PID}/releases?limit=50`).then((r) => r.items);
    // The test repository's own policy: both merge methods, as the default allows only squash.
    if (!(await page.request.get(`${STUB}/repos/${repo}/contents/egret.yml`, { headers: { authorization: "Bearer e2e" } })).ok()) {
      pushCommit(repo, "main", false, "egret.yml", "merge:\n  methods: [squash, merge]\n");
    }
    await call(page, "POST", `/dbt/projects/${PID}/policy/reload`);
    const mainSha = await stubRef("main");
    const baseline =
      (await releases()).find((r) => r.sha === mainSha) ??
      (await call<Release>(page, "POST", `/dbt/projects/${PID}/releases`, { sha: mainSha }));
    for (const env of await envs()) {
      if ((env.name !== PROD && env.name !== STAGING) || env.release_id === baseline.id) continue;
      const dep = await call<Deployment>(page, "POST", `/dbt/projects/${PID}/environments/${env.id}/deployments`, {
        release_id: baseline.id,
        kind: "promote",
      });
      if (dep.status === "pending_approval") await call(approver, "POST", `/dbt/projects/${PID}/deployments/${dep.id}/approve`);
      await expect
        .poll(async () => (await call<Deployment>(page, "GET", `/dbt/projects/${PID}/deployments/${dep.id}`)).status, { timeout: 180_000 })
        .toBe("active");
    }

    // ── Screens ──────────────────────────────────────────────────────────────────────────────
    const heading = page.getByRole("heading", { level: 1 });
    const dev = page.locator('[data-name="Development"]');
    const subSection = page.locator('[data-name="Sub-issues"]');
    const openIssue = async (n: number) => {
      await page.goto(`/pipelines/${WS}/issues/EG-${n}`);
      await expect(heading).toContainText(`EG-${n}`);
    };
    const openChange = async (on: Page, n: number) => {
      await on.goto(`/pipelines/${WS}/changes/${PID}/${n}`);
      await expect(on.getByRole("heading", { level: 1 })).toContainText(`#${n}`);
    };
    /** The issue's Development block shows the pull request with exactly this stage. Opened again
     *  until it does: while a release is read again after a merge, the server says no stage. */
    const stageOnIssue = async (issue: number, pr: number, stage: string | null) => {
      await expect(async () => {
        await openIssue(issue);
        await expect(dev.getByText(stage ? `#${pr} · ${stage}` : `#${pr}`, { exact: true })).toBeVisible({ timeout: 5_000 });
      }).toPass({ timeout: CONTENTS.timeout });
    };

    const approvePull = async (pr: number) => {
      seedCi(pr);
      await openChange(approver, pr);
      await approver.getByTestId("review-form").getByRole("button", { name: "Approve" }).click();
      await expect(approver.getByTestId("cr-timeline")).toContainText("approved these changes");
    };
    const mergePull = async (pr: number, method: "Squash and merge" | "Create a merge commit") => {
      await openChange(page, pr);
      await page.getByRole("button", { name: "Merge pull request" }).click();
      const dialog = page.getByRole("dialog", { name: `Merge #${pr}` });
      await dialog.getByRole("radio", { name: method }).check();
      const merged = page.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith(`/change-requests/${pr}/merge`));
      await dialog.getByRole("button", { name: "Merge pull request" }).click();
      expect((await merged).status(), await (await merged).text()).toBe(200);
      await expect(dialog).toHaveCount(0);
    };

    const createRelease = async (): Promise<Release> => {
      const sha = await stubRef("main");
      await page.goto(`/pipelines/${WS}/deploy?project=${PID}`);
      await page.getByRole("button", { name: "Create release" }).click();
      const dialog = page.getByRole("dialog", { name: "Create release" });
      await dialog.getByLabel("Commit SHA").fill(sha);
      const made = page.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith(`/dbt/projects/${PID}/releases`));
      await dialog.getByRole("button", { name: "Create release" }).click();
      const res = await made;
      expect(res.ok(), await res.text()).toBe(true);
      await expect(dialog).toHaveCount(0);
      return (await res.json()) as Release;
    };

    const deploymentUrl = () => new RegExp(`/deploy/${PID}/deployments/[0-9a-f-]{36}$`);
    const heading1 = (on: Page) => on.getByRole("heading", { level: 1, name: /^(Deployment|Rollback) to / });
    /** The badge beside the deployment's heading: the Deploy page behind it has the same badges. */
    const status = (on: Page, text: string) => heading1(on).locator("..").getByText(text, { exact: true });
    const active = async (on: Page) => expect(status(on, "Active")).toBeVisible({ timeout: 180_000 });
    /** Ask for a deployment on the Deploy page; leaves `page` on the deployment. */
    const deploy = async (environment: string, release: Release): Promise<string> => {
      await page.goto(`/pipelines/${WS}/deploy?project=${PID}`);
      await page.getByRole("button", { name: /Deploy release/ }).click();
      const dialog = page.getByRole("dialog", { name: "Deploy release" });
      await dialog.getByLabel("Environment").click();
      await page.getByRole("option", { name: environment, exact: true }).click();
      await dialog.getByLabel("Release").click();
      await page.getByRole("option", { name: `${release.label} (${release.sha.slice(0, 7)})` }).click();
      await dialog.getByRole("button", { name: "Deploy", exact: true }).click();
      await page.waitForURL(deploymentUrl());
      await expect(heading1(page)).toHaveText(`Deployment to ${environment}`);
      return page.url();
    };
    const approveDeployment = async (url: string) => {
      await approver.goto(url);
      await approver.getByRole("button", { name: "Approve", exact: true }).click();
      await active(approver);
    };
    const list = (name: string) => page.getByRole("list", { name });

    // ── 1. Issue, two sub-issues, a milestone, assignee ──────────────────────────────────────
    const milestone = `Journey ${RUN}`;
    await page.goto(`/pipelines/${WS}/milestones`);
    await page.getByRole("button", { name: "New milestone" }).first().click();
    const msDialog = page.getByRole("dialog", { name: "New milestone" });
    await msDialog.getByLabel("Title").fill(milestone);
    await msDialog.getByRole("button", { name: "Create", exact: true }).click();
    await expect(msDialog).toHaveCount(0);

    const setMilestone = async () => {
      await page.getByRole("button", { name: "Edit milestone" }).click();
      await page.getByRole("menuitemcheckbox", { name: milestone }).click();
      await expect(page.getByRole("complementary", { name: "Issue details" }).getByRole("link", { name: milestone })).toBeVisible();
    };
    const numberInUrl = () => Number(/\/issues\/EG-(\d+)$/.exec(page.url())![1]);

    await page.goto(`/pipelines/${WS}/issues`);
    await page.getByRole("button", { name: "New issue" }).first().click();
    const newDialog = page.getByRole("dialog", { name: "Create new issue" });
    await newDialog.getByLabel("Add a title").fill(`Refunds ${RUN}`);
    await newDialog.getByRole("button", { name: "Create", exact: true }).click();
    await page.waitForURL(/\/issues\/EG-\d+$/);
    const parent = numberInUrl();
    await setMilestone();
    await page.getByRole("button", { name: "Assign yourself" }).click();
    await expect(page.getByRole("button", { name: "Assign yourself" })).toHaveCount(0);

    const subIssue = async (title: string): Promise<number> => {
      await openIssue(parent);
      await page.getByRole("button", { name: "Create sub-issue" }).click();
      const dialog = page.getByRole("dialog", { name: "Create sub-issue" });
      await dialog.getByLabel("Add a title").fill(title);
      const before = page.url();
      await dialog.getByRole("button", { name: "Create", exact: true }).click();
      await page.waitForURL((u) => u.href !== before && /\/issues\/EG-\d+$/.test(u.pathname));
      const n = numberInUrl();
      await expect(heading).toContainText(title);
      await setMilestone();
      return n;
    };
    const first = await subIssue(`Book refunds ${RUN}`);
    const second = await subIssue(`Test refunds ${RUN}`);
    await openIssue(parent);
    await expect(subSection.getByTitle("Sub-issues").first()).toHaveText("0 of 2");

    // ── 2. Branch from the issue, a commit, a pull request ───────────────────────────────────
    const pullFromIssue = async (issue: number): Promise<{ pr: number; title: string }> => {
      await openIssue(issue);
      await dev.getByRole("button", { name: "Create a branch" }).click();
      const branchDialog = page.getByRole("dialog", { name: "Create a branch" });
      const branch = await branchDialog.getByLabel("Branch name").inputValue();
      await branchDialog.getByRole("button", { name: "Create branch" }).click();
      await expect(dev.getByRole("button", { name: `Copy git command for ${branch}` })).toBeVisible();
      pushCommit(repo, branch, false);
      await dev.getByRole("button", { name: "Create pull request" }).click();
      const prDialog = page.getByRole("dialog", { name: "Open a pull request" });
      await expect(prDialog.getByLabel("Description (optional)")).toHaveValue(`Closes EG-${issue}`);
      const title = await prDialog.getByLabel("Title").inputValue();
      await prDialog.getByRole("button", { name: "Create pull request" }).click();
      await page.waitForURL(new RegExp(`/changes/${PID}/\\d+$`));
      return { pr: Number(page.url().split("/").pop()), title };
    };
    const one = await pullFromIssue(first);
    await openIssue(first);
    await expect(dev.getByRole("link", { name: `#${one.pr} ${one.title}` })).toBeVisible();
    await expect(page.locator('[data-name="state"]')).toHaveText("Open");
    expect((await call<{ status: string }>(page, "GET", `/dbt/plan/issues/${first}`)).status).toBe("todo");

    // ── 3. A second person approves; squash merge in Egret ───────────────────────────────────
    await approvePull(one.pr);
    await mergePull(one.pr, "Squash and merge");
    await openIssue(first);
    await expect(page.locator('[data-name="state"]')).toHaveText("Closed");
    await stageOnIssue(first, one.pr, null);
    await openIssue(parent);
    await expect(subSection.getByTitle("Sub-issues").first()).toHaveText("1 of 2");

    // ── 4. Release, staging ──────────────────────────────────────────────────────────────────
    const release1 = await createRelease();
    await deploy(STAGING, release1);
    await active(page);
    await expect(list("Delivered")).toContainText(`EG-${first}`, CONTENTS);
    await stageOnIssue(first, one.pr, "In staging");
    await openChange(page, one.pr);
    await expect(page.getByTestId("cr-delivery")).toContainText("In staging", CONTENTS);

    // ── 5. Production requested ──────────────────────────────────────────────────────────────
    const prod1 = await deploy(PROD, release1);
    await expect(status(page, "Waiting for approval")).toBeVisible();
    await expect(list("Will deliver")).toContainText(`EG-${first}`, CONTENTS);
    await stageOnIssue(first, one.pr, "In staging");

    // ── 6. Approved ──────────────────────────────────────────────────────────────────────────
    await approveDeployment(prod1);
    await page.goto(prod1);
    await expect(list("Delivered")).toContainText(`EG-${first}`, CONTENTS);
    await shot("deployment-delivered");
    await stageOnIssue(first, one.pr, "Live in production");
    await shot("issue-development", dev);
    await openChange(page, one.pr);
    await expect(page.getByTestId("cr-delivery")).toContainText("Live in production", CONTENTS);
    await shot("pull-request-head");
    await openIssue(parent);
    await expect(subSection.getByRole("link", { name: `Merged, live in production, #${one.pr}` })).toBeVisible();
    await shot("sub-issues", subSection);

    // ── 7. The second one with a merge commit; close the parent ──────────────────────────────
    const two = await pullFromIssue(second);
    await approvePull(two.pr);
    await mergePull(two.pr, "Create a merge commit");
    await openIssue(second);
    await expect(page.locator('[data-name="state"]')).toHaveText("Closed");
    await openIssue(parent);
    await page.getByRole("button", { name: "Close issue" }).click();
    await expect(page.locator('[data-name="state"]')).toHaveText("Closed");
    await expect(subSection.getByTitle("Sub-issues").first()).toHaveText("2 of 2");
    await page.goto(`/pipelines/${WS}/milestones`);
    const msRow = page.locator(`[data-name="milestone ${milestone}"]`);
    await expect(msRow).toContainText("100% complete · 0 open · 3 closed");

    // ── 8. A revert of the first, merged and not deployed ────────────────────────────────────
    const revertBranch = `revert-${one.pr}-${RUN}`;
    const revertTitle = `Revert refunds ${RUN}`;
    pushCommit(repo, revertBranch, true);
    await page.goto(`/pipelines/${WS}/changes`);
    await page.getByRole("button", { name: "New pull request" }).click();
    const listDialog = page.getByRole("dialog");
    await listDialog.getByLabel("Branch to merge").fill(revertBranch);
    await listDialog.getByRole("button", { name: revertBranch, exact: true }).click();
    await listDialog.getByLabel("Title").fill(revertTitle);
    await listDialog.getByLabel("Description (optional)").fill(`Reverts ${repo}#${one.pr}`);
    await listDialog.getByRole("button", { name: "Create pull request" }).click();
    await page.waitForURL(new RegExp(`/changes/${PID}/\\d+$`));
    const revert = Number(page.url().split("/").pop());
    await approvePull(revert);
    await mergePull(revert, "Squash and merge");
    await stageOnIssue(first, one.pr, "Live in production");

    // ── 9. The revert goes out ───────────────────────────────────────────────────────────────
    const release2 = await createRelease();
    await deploy(STAGING, release2);
    await active(page);
    await expect(list("Taken back")).toContainText(`EG-${first}`, CONTENTS);
    await stageOnIssue(first, one.pr, "Live in production");
    const prod2 = await deploy(PROD, release2);
    await approveDeployment(prod2);
    await page.goto(prod2);
    await expect(list("Delivered")).toContainText(`EG-${second}`, CONTENTS);
    await expect(list("Delivered")).not.toContainText(`EG-${first}`);
    await expect(list("Taken back")).toContainText(`EG-${first}`, CONTENTS);
    await shot("deployment-both-lists");
    await stageOnIssue(first, one.pr, `Reverted by #${revert}`);
    await expect(page.locator('[data-name="state"]')).toHaveText("Closed");

    // ── 10. Roll production back ─────────────────────────────────────────────────────────────
    await page.goto(`/pipelines/${WS}/deploy?project=${PID}`);
    await page.getByRole("button", { name: `Roll back ${PROD}` }).click();
    const rollback = page.getByRole("dialog", { name: "Roll back" });
    await expect(rollback.getByLabel("Release")).toContainText(release1.label);
    await rollback.getByRole("button", { name: "Roll back", exact: true }).click();
    await page.waitForURL(deploymentUrl());
    const rolledBack = page.url();
    await expect(heading1(page)).toBeVisible();
    // Active with nobody's approval, although the environment asks for one.
    await active(page);
    await expect(page.getByText("A rollback needs no approval.", { exact: true })).toBeVisible();
    await page.goto(rolledBack);
    await expect(list("Delivered")).toContainText(`EG-${first}`, CONTENTS);
    await expect(list("Taken back")).toContainText(`EG-${second}`, CONTENTS);
    await expect(list("Taken back")).not.toContainText(`EG-${first}`);
    await stageOnIssue(first, one.pr, "Live in production");

    // ── 11. A reader who may not read environments ───────────────────────────────────────────
    const reader = await signInAs(browser, base, READER);
    watch(reader.context(), () => base, problems);
    await reader.goto(`/pipelines/${WS}/issues/EG-${first}`);
    const readerDev = reader.locator('[data-name="Development"]');
    await expect(readerDev.getByRole("link", { name: `#${one.pr} ${one.title}` })).toBeVisible();
    await expect(readerDev.getByText(`#${one.pr}`, { exact: true })).toBeVisible();
    await expect(readerDev).not.toContainText(/Live in production|In staging|Reverted/);
    await reader.context().close();

    // ── 12. A merge the webhook reports late ─────────────────────────────────────────────────
    const late = await call<{ number: number }>(page, "POST", "/dbt/plan/issues", { title: `Late hook ${RUN}` });
    const lateBranch = `late-${RUN}`;
    pushCommit(repo, lateBranch, true);
    const lateCr = await call<{ number: number; head_sha: string }>(page, "POST", `/dbt/projects/${PID}/change-requests`, {
      branch: lateBranch,
      title: `Late hook ${RUN}`,
      description: `Closes EG-${late.number}`,
    });
    const merged = await page.request.put(`${STUB}/repos/${repo}/pulls/${lateCr.number}/merge`, {
      headers: { Authorization: "Bearer stub-token" },
      data: { sha: lateCr.head_sha, merge_method: "squash" },
    });
    expect(merged.ok(), await merged.text()).toBe(true);
    // Released and in staging before Egret has heard of the merge.
    const release3 = await createRelease();
    const lateDeployment = await deploy(STAGING, release3);
    await active(page);
    expect((await call<{ state: string }>(page, "GET", `/dbt/plan/issues/${late.number}`)).state).toBe("open");
    const { secret } = await call<{ secret: string }>(page, "POST", `/dbt/projects/${PID}/git-host/webhook-secret`);
    const body = JSON.stringify({
      action: "closed",
      pull_request: { number: lateCr.number, merged: true, base: { repo: { full_name: repo } }, head: { repo: { full_name: repo } } },
    });
    const hook = await page.request.post(`/api/hooks/dbt/${WS}/${PID}/github`, {
      headers: {
        "Content-Type": "application/json",
        "X-GitHub-Event": "pull_request",
        "X-Hub-Signature-256": `sha256=${createHmac("sha256", secret).update(body).digest("hex")}`,
        "X-GitHub-Delivery": `journey-${RUN}`,
      },
      data: body,
    });
    expect(hook.ok(), await hook.text()).toBe(true);
    await expect
      .poll(async () => (await call<{ state: string }>(page, "GET", `/dbt/plan/issues/${late.number}`)).state, { timeout: 60_000 })
      .toBe("closed");
    await page.goto(lateDeployment);
    await expect(list("Delivered")).toContainText(`EG-${late.number}`, CONTENTS);
    await stageOnIssue(late.number, lateCr.number, "In staging");

    await approver.context().close();
    expect(problems).toEqual([]);
  });
});
