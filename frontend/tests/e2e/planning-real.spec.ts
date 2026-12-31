import { test, expect as baseExpect, type Browser, type Page, type Request } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { csrf, loginLocalAdmin } from "./helpers";

const expect = baseExpect.configure({ timeout: 30_000 });

/**
 * The Plan screens against the REAL backend (egret serve + Postgres + the local stub of the GitHub
 * REST API that `dbt-review-real.spec.ts` uses). Opt-in: EGRET_E2E_PLANNING_REAL=1.
 *
 * Required environment:
 *   EGRET_E2E_DBT_PROJECT       the dbt project whose git host points at the GitHub stub
 *   EGRET_E2E_GIT_STUB_URL      the stub's HTTP API, e.g. http://127.0.0.1:18099 (default below)
 *   EGRET_E2E_PG_CONTAINER      Postgres container name for the CI/mirror rows (docker exec psql)
 *   EGRET_E2E_BASE_URL          the Vite server proxying /api (Playwright's baseURL). The spec can
 *                               run against the dev server, or (faster and lighter) the production
 *                               build: `npm run build` then `EGRET_E2E_VITE_PORT=... EGRET_E2E_API=...
 *                               ./node_modules/.bin/vite preview --config tests/e2e/vite.e2e.config.mts`.
 *   EGRET_E2E_WORKSPACE         workspace slug (default: `default`)
 *   EGRET_E2E_OTHER_WORKSPACE   a second workspace (default: `other`), created by this spec
 *   EGRET_E2E_EMAIL/PASSWORD    the local platform admin (default: admin@egret.local / Admin12345!)
 *
 * The spec seeds its own reader/writer/reviewer users, roles and second workspace through psql;
 * the stub's git repo must be on `EGRET_E2E_GIT_STUB_URL` (the demo `githost-stub`). Branches are
 * pushed over the stub's git smart HTTP, merges are made on the stub or in Egret, and the merge
 * webhook is signed with a freshly rotated secret. No request leaves the local machine.
 */
const ENABLED = process.env.EGRET_E2E_PLANNING_REAL === "1";
const PID = process.env.EGRET_E2E_DBT_PROJECT ?? "";
const STUB = (process.env.EGRET_E2E_GIT_STUB_URL ?? "http://127.0.0.1:18099").replace(/\/+$/, "");
const WS = process.env.EGRET_E2E_WORKSPACE ?? "default";
const OTHER = process.env.EGRET_E2E_OTHER_WORKSPACE ?? "other";
const PG = process.env.EGRET_E2E_PG_CONTAINER ?? "egret-dev-postgres-1";
const PG_USER = process.env.EGRET_E2E_PG_USER ?? "egret";
const PG_DB = process.env.EGRET_E2E_PG_DB ?? "egret";
const ADMIN_EMAIL = process.env.EGRET_E2E_EMAIL ?? "admin@egret.local";
const USER_PASSWORD = "Reviewer12345!";
const REVIEWER = "reviewer@egret.local";
const READER = "reader@egret.local";
const WRITER = "writer@egret.local";
const RUN = process.env.EGRET_E2E_RUN_ID ?? `${Date.now()}`;

/** Argon2id hash of `Reviewer12345!`, the local test-user password (deploy/seed-dbt-demo.sql). */
const USER_HASH =
  "$argon2id$v=19$m=65536,t=3,p=4$ayQzhcoHItVFstA4rewKow$cweZDMO1GoPqD7YcXiJ7qj1wFNO+YvoUmIXSH8OHzI8";

const MANIFEST_A =
  '{"nodes":{"model.shop.orders_daily":{"resource_type":"model","name":"orders_daily","unique_id":"model.shop.orders_daily","checksum":{"name":"sha256","checksum":"a"},"config":{"materialized":"table"},"columns":{}}},"sources":{}}';
const MANIFEST_B =
  '{"nodes":{"model.shop.orders_daily":{"resource_type":"model","name":"orders_daily","unique_id":"model.shop.orders_daily","checksum":{"name":"sha256","checksum":"b"},"config":{"materialized":"table"},"columns":{}}},"sources":{}}';

interface IssueDto {
  number: number;
  key: string;
  title: string;
  status: string;
  state: string;
  close_reason: string | null;
  closed_by: { id?: string; display_name?: string } | null;
  closed_at: string | null;
  pull_requests: { number: number; state: string; from_description: boolean }[] | null;
  pull_requests_count: number;
  labels: { id: string; name: string }[];
  milestone: { id: string; title: string } | null;
  children: IssueDto[];
  description: string;
  text_version: number;
}

interface ChangeRequestDto {
  number: number;
  head_sha: string;
  status: string;
  title: string;
}

interface BoardDto {
  name: string;
}

interface ApiResult<T> {
  status: number;
  body: T;
}

function sql(query: string): string {
  return execFileSync("docker", ["exec", PG, "psql", "-U", PG_USER, "-d", PG_DB, "-At", "-c", query]).toString().trim();
}

const sq = (value: string) => value.replace(/'/g, "''");
const re = (value: string) => value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

async function api<T = Record<string, unknown>>(
  page: Page,
  method: string,
  path: string,
  data?: unknown,
  workspace = WS,
): Promise<ApiResult<T>> {
  const headers = await csrf(page.context());
  const res = await page.request.fetch(`/api/ws/${workspace}${path}`, { method, data, headers });
  const text = await res.text();
  let body: unknown;
  try {
    body = text ? JSON.parse(text) : {};
  } catch {
    body = {};
  }
  return { status: res.status(), body: body as T };
}

/** Seed roles, users, memberships and the second workspace. Idempotent; safe on a fresh or reused DB. */
function seedFixtures(): void {
  const admin = sq(ADMIN_EMAIL);
  const ws = sq(WS);
  const other = sq(OTHER);
  sql(`
    INSERT INTO roles (scope, name, description) VALUES
      ('workspace', 'plan_reader', 'dbt read + plan read only'),
      ('workspace', 'plan_writer', 'dbt read + plan read/write, no cr:read')
    ON CONFLICT (scope, name) DO NOTHING;
    INSERT INTO role_permissions (role_id, permission)
    SELECT r.id, p.permission FROM roles r, (VALUES ('dbt:read'), ('dbt:plan:read')) p(permission)
    WHERE r.scope = 'workspace' AND r.name = 'plan_reader' ON CONFLICT DO NOTHING;
    INSERT INTO role_permissions (role_id, permission)
    SELECT r.id, p.permission FROM roles r, (VALUES ('dbt:read'), ('dbt:plan:read'), ('dbt:plan:write')) p(permission)
    WHERE r.scope = 'workspace' AND r.name = 'plan_writer' ON CONFLICT DO NOTHING;
    INSERT INTO users (provider, email, name, password_hash) VALUES
      ('local', '${sq(REVIEWER)}', 'Demo Reviewer', '${USER_HASH}'),
      ('local', '${sq(READER)}', 'Plan Reader', '${USER_HASH}'),
      ('local', '${sq(WRITER)}', 'Plan Writer', '${USER_HASH}')
    ON CONFLICT (email) DO NOTHING;
    INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id, granted_by)
    SELECT 'user', u.id, r.id, 'workspace', w.id, (SELECT id FROM users WHERE email = '${admin}')
    FROM (VALUES ('${sq(REVIEWER)}', 'ws_editor'), ('${sq(READER)}', 'plan_reader'), ('${sq(WRITER)}', 'plan_writer')) m(email, role)
    JOIN users u ON u.email = m.email
    JOIN roles r ON r.scope = 'workspace' AND r.name = m.role
    JOIN workspaces w ON w.slug IN ('${ws}', '${other}')
    ON CONFLICT DO NOTHING;
    INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id, granted_by)
    SELECT 'user', u.id, r.id, 'workspace', w.id, u.id
    FROM users u, roles r, workspaces w
    WHERE u.email = '${admin}' AND r.scope = 'workspace' AND r.name = 'ws_admin'
      AND w.slug IN ('${ws}', '${other}')
    ON CONFLICT DO NOTHING;
    INSERT INTO workspace_features (workspace_id, feature, enabled)
    SELECT id, 'dbt', true FROM workspaces WHERE slug IN ('${ws}', '${other}')
    ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = true, updated_at = now();
  `);
  sql(`
    INSERT INTO workspaces (slug, name, created_by)
    SELECT '${other}', 'Other', id FROM users WHERE email = '${admin}'
    ON CONFLICT (slug) DO NOTHING;
  `);
  // Grants that reference the workspace row created by the previous statement.
  sql(`
    INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id, granted_by)
    SELECT 'user', u.id, r.id, 'workspace', w.id, u.id
    FROM users u, roles r, workspaces w
    WHERE u.email = '${admin}' AND r.scope = 'workspace' AND r.name = 'ws_admin' AND w.slug = '${other}'
    ON CONFLICT DO NOTHING;
    INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id, granted_by)
    SELECT 'user', u.id, r.id, 'workspace', w.id, (SELECT id FROM users WHERE email = '${admin}')
    FROM (VALUES ('${sq(REVIEWER)}', 'ws_editor'), ('${sq(READER)}', 'plan_reader'), ('${sq(WRITER)}', 'plan_writer')) m(email, role)
    JOIN users u ON u.email = m.email
    JOIN roles r ON r.scope = 'workspace' AND r.name = m.role
    JOIN workspaces w ON w.slug = '${other}'
    ON CONFLICT DO NOTHING;
    INSERT INTO workspace_features (workspace_id, feature, enabled)
    SELECT id, 'dbt', true FROM workspaces WHERE slug = '${other}'
    ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = true, updated_at = now();
  `);
}

/** A release with a manifest, so the gate can classify a change request as `minor`. */
function ensureBaseline(): string {
  const existing = sql(`SELECT release_id FROM dbt.release_manifests WHERE project_id = '${sq(PID)}' LIMIT 1`);
  if (existing) return existing.split("\n")[0]!;
  const next = Number(sql(`SELECT COALESCE(MAX(number), 0) + 1 FROM dbt.releases WHERE project_id = '${sq(PID)}'`));
  const sha = `${RUN}${"a".repeat(40)}`.slice(0, 40).replace(/[^0-9a-f]/g, "0");
  const rel = sql(`
    WITH rel AS (
      INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source, created_by)
      VALUES ('${sq(PID)}', ${next}, '${sha}', '1.10', 'ci', (SELECT id FROM users WHERE email = '${sq(ADMIN_EMAIL)}'))
      RETURNING id, project_id
    )
    INSERT INTO dbt.release_manifests (project_id, release_id, content)
    SELECT project_id, id, convert_to('${MANIFEST_A}', 'UTF8') FROM rel
    RETURNING release_id
  `);
  return rel.split("\n")[0]!;
}

/** A passed CI run with the default required checks and a manifest one model-checksum away from the baseline. */
function seedCi(crNumber: number): void {
  const rel = ensureBaseline();
  const run = sql(`
    INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, schema_name, baseline_release_id)
    SELECT project_id, id, head_sha, 'push', 'passed', 'ci_e2e_${RUN.slice(-8)}_${crNumber}', '${rel}'
    FROM dbt.change_requests WHERE project_id = '${sq(PID)}' AND number = ${crNumber}
    RETURNING id
  `).split("\n")[0]!;
  for (const name of ["parse", "lint", "slim-build", "tests"]) {
    sql(`INSERT INTO dbt.ci_checks (run_id, name, status) VALUES ('${run}', '${name}', 'passed')`);
  }
  sql(`INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ('${run}', 'manifest.json', convert_to('${MANIFEST_B}', 'UTF8'))`);
}

/**
 * Push a commit to the stub's git repo over its HTTP smart transport, on a fresh branch, or on top of one
 * that already stands there (`existing`).
 */
function pushBranch(repo: string, branch: string, existing = false): void {
  const dir = mkdtempSync(join(tmpdir(), "a10-t4f-branch-"));
  const env = { ...process.env, GIT_TERMINAL_PROMPT: "0", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
  try {
    execFileSync("git", ["clone", "-q", `${STUB}/${repo}.git`, dir], { env });
    execFileSync("git", existing ? ["checkout", "-q", branch] : ["checkout", "-q", "-b", branch], { cwd: dir, env });
    execFileSync(
      "git",
      ["-c", "user.name=e2e", "-c", "user.email=e2e@egret.local", "commit", "-q", "--allow-empty", "-m", `e2e: ${branch}`],
      { cwd: dir, env },
    );
    execFileSync("git", ["push", "-q", "origin", branch], { cwd: dir, env });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

async function signInAs(browser: Browser, base: string, email: string, password: string): Promise<Page> {
  const context = await browser.newContext({ baseURL: base });
  const page = await context.newPage();
  await page.setViewportSize({ width: 1280, height: 900 });
  const cfgLoaded = page.waitForResponse((r) => r.url().includes("/api/auth/config") && r.ok(), { timeout: 15_000 });
  await page.goto("/login");
  await cfgLoaded;
  const toggle = page.getByRole("button", { name: "Admin sign-in (break-glass)" });
  if (await toggle.isVisible().catch(() => false)) await toggle.click();
  await expect(page.getByPlaceholder("Email")).toBeVisible({ timeout: 10_000 });
  await page.getByPlaceholder("Email").fill(email);
  await page.getByPlaceholder("Password").fill(password);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.waitForURL(/\/explore\/[^/]+\//, { timeout: 20_000 });
  return page;
}

test.describe("Plan screens on the real backend", () => {
  test.skip(!ENABLED || !PID, "opt-in: EGRET_E2E_PLANNING_REAL=1 and EGRET_E2E_DBT_PROJECT=<project id>");
  test.setTimeout(300_000);

  test("issues, conflict, board, labels, milestone, pull requests, closing, links, states and hostile text", async ({
    page,
    browser,
  }) => {
    seedFixtures();
    await page.setViewportSize({ width: 1280, height: 900 });
    const pageErrors: string[] = [];
    page.on("pageerror", (error) => pageErrors.push(error.message));
    await loginLocalAdmin(page);
    const base = new URL(page.url()).origin;
    const me = (await (await page.request.get("/api/auth/me")).json()) as { user_id: string };

    const project = await api<{ repo_url: string }>(page, "GET", `/dbt/projects/${PID}`);
    expect(project.status, JSON.stringify(project.body)).toBe(200);
    const repo = new URL(project.body.repo_url).pathname.replace(/^\/+/, "").replace(/\.git$/, "");
    expect(repo).toContain("/");

    let webhookSecret = "";
    async function rotateWebhook(): Promise<string> {
      if (webhookSecret) return webhookSecret;
      const r = await api<{ secret: string }>(page, "POST", `/dbt/projects/${PID}/git-host/webhook-secret`);
      expect(r.status, JSON.stringify(r.body)).toBe(200);
      webhookSecret = r.body.secret;
      return webhookSecret;
    }

    async function stubMerge(crNumber: number, headSha: string): Promise<void> {
      const res = await page.request.put(`${STUB}/repos/${repo}/pulls/${crNumber}/merge`, {
        headers: { Authorization: "Bearer stub-token", "Content-Type": "application/json" },
        data: { sha: headSha, merge_method: "squash" },
      });
      expect(res.status(), await res.text()).toBe(200);
      expect(((await res.json()) as { merged?: boolean }).merged).toBe(true);
    }

    async function deliverMerge(crNumber: number): Promise<void> {
      const secret = await rotateWebhook();
      const raw = JSON.stringify({
        action: "closed",
        pull_request: {
          number: crNumber,
          merged: true,
          base: { repo: { full_name: repo } },
          head: { repo: { full_name: repo } },
        },
      });
      const sig = `sha256=${createHmac("sha256", secret).update(raw).digest("hex")}`;
      const res = await page.request.post(`/api/hooks/dbt/${WS}/${PID}/github`, {
        headers: {
          "Content-Type": "application/json",
          "X-GitHub-Event": "pull_request",
          "X-Hub-Signature-256": sig,
          "X-GitHub-Delivery": `e2e-${RUN}-${crNumber}-${Date.now()}`,
        },
        data: raw,
      });
      expect(res.status(), await res.text()).toBe(200);
      expect(((await res.json()) as { outcome: string }).outcome).toBe("accepted");
    }

    let reviewerPage: Page | undefined;
    try {
      // ── 1. Issue, sub-issue, sub-sub-issue ────────────────────────────────────────────────
      const parentTitle = `E2E parent ${RUN}`;
      await page.goto(`/pipelines/${WS}/issues`);
      await expect(page.getByRole("heading", { level: 1, name: "Issues" })).toBeVisible();
      await expect(page.getByRole("textbox", { name: "Search" })).toHaveValue("is:open");
      await page.getByRole("button", { name: "New issue" }).first().click();
      const newDialog = page.getByRole("dialog", { name: "Create new issue" });
      await newDialog.getByLabel("Add a title").fill(parentTitle);
      await newDialog.getByRole("button", { name: "Create", exact: true }).click();
      await page.waitForURL(/\/issues\/EG-\d+$/);
      const parentNumber = Number(/\/issues\/EG-(\d+)$/.exec(page.url())![1]);
      await expect(page.getByRole("heading", { level: 1 })).toContainText(parentTitle);
      await expect(page.getByRole("heading", { level: 1 })).toContainText(`EG-${parentNumber}`);

      const subTitle = `E2E sub ${RUN}`;
      const beforeSub = new URL(page.url()).pathname;
      await page.getByRole("button", { name: "Create sub-issue" }).click();
      const subDialog = page.getByRole("dialog", { name: "Create sub-issue" });
      await expect(subDialog.getByRole("combobox")).toContainText("Task");
      await subDialog.getByLabel("Add a title").fill(subTitle);
      await subDialog.getByRole("button", { name: "Create", exact: true }).click();
      await page.waitForURL((u) => u.pathname !== beforeSub && /\/issues\/EG-\d+$/.test(u.pathname));
      const subNumber = Number(/\/issues\/EG-(\d+)$/.exec(page.url())![1]);
      await expect(page.getByRole("heading", { level: 1 })).toContainText(subTitle);
      await expect(page.getByRole("link", { name: `Parent: ${parentTitle}` })).toHaveAttribute(
        "href",
        `/pipelines/${WS}/issues/EG-${parentNumber}`,
      );

      const subSubTitle = `E2E sub-sub ${RUN}`;
      const beforeSubSub = new URL(page.url()).pathname;
      await page.getByRole("button", { name: "Create sub-issue" }).click();
      const subSubDialog = page.getByRole("dialog", { name: "Create sub-issue" });
      await subSubDialog.getByLabel("Add a title").fill(subSubTitle);
      await subSubDialog.getByRole("button", { name: "Create", exact: true }).click();
      await page.waitForURL((u) => u.pathname !== beforeSubSub && /\/issues\/EG-\d+$/.test(u.pathname));
      const subSubNumber = Number(/\/issues\/EG-(\d+)$/.exec(page.url())![1]);
      await expect(page.getByRole("heading", { level: 1 })).toContainText(subSubTitle);
      await expect(page.getByRole("link", { name: `Parent: ${subTitle}` })).toBeVisible();

      await page.goto(`/pipelines/${WS}/issues/EG-${parentNumber}`);
      const subSection = page.locator('[data-name="Sub-issues"]');
      await expect(subSection.getByRole("link", { name: subTitle })).toHaveAttribute(
        "href",
        `/pipelines/${WS}/issues/EG-${subNumber}`,
      );
      await expect(subSection.getByTitle("Sub-issues").first()).toHaveText("0 of 1");
      await page.goto(`/pipelines/${WS}/issues`);
      const subSubRow = page.locator(`[data-name="issue EG-${subSubNumber}"]`);
      await expect(subSubRow.getByRole("link", { name: subSubTitle })).toHaveAttribute(
        "href",
        `/pipelines/${WS}/issues/EG-${subSubNumber}`,
      );

      // ── 2. Two browsers on one text: 409 keeps both texts ─────────────────────────────────
      reviewerPage = await signInAs(browser, base, REVIEWER, USER_PASSWORD);
      await page.goto(`/pipelines/${WS}/issues/EG-${parentNumber}`);
      await reviewerPage.goto(`/pipelines/${WS}/issues/EG-${parentNumber}`);
      await expect(reviewerPage.getByRole("heading", { level: 1 })).toContainText(parentTitle);
      await page.getByRole("button", { name: "Edit description" }).click();
      await page.getByRole("textbox", { name: "Description" }).fill(`Admin text ${RUN}`);
      await reviewerPage.getByRole("button", { name: "Edit description" }).click();
      await reviewerPage.getByRole("textbox", { name: "Description" }).fill(`Reviewer text ${RUN}`);
      await reviewerPage.locator('[data-name="Description"]').getByRole("button", { name: "Save", exact: true }).click();
      await expect(
        reviewerPage.locator('[data-name="Description"]').getByRole("button", { name: "Edit description" }),
      ).toBeVisible();
      await expect
        .poll(async () => (await api<IssueDto>(page, "GET", `/dbt/plan/issues/${parentNumber}`)).body.description)
        .toBe(`Reviewer text ${RUN}`);
      await page.locator('[data-name="Description"]').getByRole("button", { name: "Save", exact: true }).click();
      const conflict = page.getByRole("region", { name: "Text conflict" });
      await expect(conflict).toBeVisible();
      await expect(conflict).toContainText(`Admin text ${RUN}`);
      await expect(conflict).toContainText(`Reviewer text ${RUN}`);
      await expect(conflict.getByRole("button", { name: "Keep mine" })).toBeVisible();
      await expect(conflict.getByRole("button", { name: "Use theirs" })).toBeVisible();
      await conflict.getByRole("button", { name: "Keep mine" }).click();
      await expect(page.getByRole("region", { name: "Text conflict" })).toHaveCount(0);
      await expect(page.locator('[data-name="Description"]')).toContainText(`Admin text ${RUN}`);
      const saved = await api<IssueDto>(page, "GET", `/dbt/plan/issues/${parentNumber}`);
      expect(saved.body.description).toBe(`Admin text ${RUN}`);

      // ── 3. Move on the board ──────────────────────────────────────────────────────────────
      await page.goto(`/pipelines/${WS}/board`);
      const board = await api<BoardDto>(page, "GET", "/dbt/plan/board");
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(board.body.name);
      const subKey = `EG-${subNumber}`;
      await page.locator(`[data-name="card ${subKey}"]`).getByRole("button", { name: `Move ${subKey}` }).click();
      await page.getByRole("menuitem", { name: "In progress" }).click();
      await expect(page.getByText(`${subKey} moved to In progress`)).toHaveCount(1);
      await expect(page.locator('[data-name="column In progress"]')).toContainText(subTitle);
      await expect
        .poll(async () => (await api<IssueDto>(page, "GET", `/dbt/plan/issues/${subNumber}`)).body.status)
        .toBe("in_progress");
      await page.reload();
      await expect(page.locator('[data-name="column In progress"]')).toContainText(subTitle);

      // ── 4. Labels ─────────────────────────────────────────────────────────────────────────
      const labelName = `e2e-label-${RUN}`;
      await page.goto(`/pipelines/${WS}/issues/EG-${parentNumber}`);
      await expect(page.getByRole("heading", { level: 1 })).toContainText(parentTitle);
      const aside = page.getByRole("complementary", { name: "Issue details" });
      await page.getByRole("button", { name: "Edit labels" }).click();
      await page.getByPlaceholder("Find or create a label").fill(labelName);
      await page.getByPlaceholder("Find or create a label").press("Enter");
      await expect(aside.getByText(labelName, { exact: true }).first()).toBeVisible();
      const labelled = await api<IssueDto>(page, "GET", `/dbt/plan/issues/${parentNumber}`);
      expect(labelled.body.labels.map((l) => l.name)).toContain(labelName);

      // ── 5. Milestone ──────────────────────────────────────────────────────────────────────
      const milestoneTitle = `M ${RUN}`;
      await page.goto(`/pipelines/${WS}/milestones`);
      await page.getByRole("button", { name: "New milestone" }).first().click();
      const msDialog = page.getByRole("dialog", { name: "New milestone" });
      await msDialog.getByLabel("Title").fill(milestoneTitle);
      await msDialog.getByLabel("Description").fill("Ship it");
      await msDialog.getByLabel("Due date").fill("2027-01-31");
      await msDialog.getByRole("button", { name: "Create", exact: true }).click();
      await expect(msDialog).toHaveCount(0);
      const msRow = page.locator(`[data-name="milestone ${milestoneTitle}"]`);
      await expect(msRow).toContainText("Due by January 31");
      await expect(msRow).toContainText("0% complete · 0 open · 0 closed");
      const msHref = await msRow.getByRole("link", { name: milestoneTitle }).getAttribute("href");
      expect(new URL(msHref!, "http://x").searchParams.get("q")).toBe(`is:open milestone:"${milestoneTitle}"`);

      await page.goto(`/pipelines/${WS}/issues/EG-${parentNumber}`);
      await page.getByRole("button", { name: "Edit milestone" }).click();
      await page.getByRole("menuitemcheckbox", { name: milestoneTitle }).click();
      await expect(aside.getByRole("link", { name: milestoneTitle })).toBeVisible();
      expect((await api<IssueDto>(page, "GET", `/dbt/plan/issues/${parentNumber}`)).body.milestone?.title).toBe(
        milestoneTitle,
      );
      await page.goto(`/pipelines/${WS}/milestones`);
      await expect(page.locator(`[data-name="milestone ${milestoneTitle}"]`)).toContainText(
        "0% complete · 1 open · 0 closed",
      );

      // ── 6. A pull request with Closes EG-… merged in Egret closes the parent, not its child ─
      const mergeIssue = await api<IssueDto>(page, "POST", "/dbt/plan/issues", { title: `E2E merge ${RUN}` });
      expect(mergeIssue.status).toBe(201);
      const mergeParent = mergeIssue.body.number;
      const mergeChildRes = await api<IssueDto>(page, "POST", "/dbt/plan/issues", {
        title: `E2E merge sub ${RUN}`,
        parent: mergeParent,
      });
      expect(mergeChildRes.status).toBe(201);
      const mergeChild = mergeChildRes.body.number;
      const mergeBranch = `e2e/close-${RUN}`;
      pushBranch(repo, mergeBranch);
      const mergePrRes = await api<ChangeRequestDto>(page, "POST", `/dbt/projects/${PID}/change-requests`, {
        branch: mergeBranch,
        title: `E2E close ${RUN}`,
        description: `Closes EG-${mergeParent}`,
      });
      expect(mergePrRes.status, JSON.stringify(mergePrRes.body)).toBe(201);
      const mergePr = mergePrRes.body.number;
      const linkedFromDescription = await api<IssueDto>(page, "GET", `/dbt/plan/issues/${mergeParent}`);
      expect(linkedFromDescription.body.pull_requests?.map((p) => p.number)).toEqual([mergePr]);
      expect(linkedFromDescription.body.pull_requests?.[0]?.from_description).toBe(true);

      seedCi(mergePr);
      // The reviewer comments and approves on the pull request page.
      const remark = `Looks good, one question ${RUN}`;
      await reviewerPage.goto(`/pipelines/${WS}/changes/${PID}/${mergePr}`);
      await reviewerPage.getByRole("textbox", { name: "Comment" }).fill(remark);
      await reviewerPage.getByRole("button", { name: "Comment", exact: true }).click();
      await expect(reviewerPage.getByTestId("cr-timeline")).toContainText(remark);
      await reviewerPage.getByTestId("review-form").getByRole("button", { name: "Approve" }).click();
      await expect(reviewerPage.getByTestId("cr-timeline")).toContainText("approved these changes");
      await expect
        .poll(async () => (await api<{ can_merge: boolean }>(page, "GET", `/dbt/projects/${PID}/change-requests/${mergePr}/gate`)).body.can_merge)
        .toBe(true);

      await page.goto(`/pipelines/${WS}/changes/${PID}/${mergePr}`);
      await expect(page.getByRole("heading", { level: 1 })).toContainText(`#${mergePr}`);
      await expect(page.getByTestId("cr-timeline")).toContainText(remark);
      const prLinked = page.locator('[data-name="Linked issues"]');
      await expect(prLinked).toContainText("Successfully merging this pull request may close these issues.");
      await expect(prLinked.getByRole("link", { name: `EG-${mergeParent} E2E merge ${RUN}` })).toBeVisible();
      await expect(prLinked).toContainText("Linked by the description. Edit it to remove the link.");
      await page.getByRole("button", { name: "Merge pull request" }).click();
      const mergeDialog = page.getByRole("dialog", { name: `Merge #${mergePr}` });
      await mergeDialog.getByRole("button", { name: "Merge pull request" }).click();
      await expect
        .poll(async () => (await api<ChangeRequestDto>(page, "GET", `/dbt/projects/${PID}/change-requests/${mergePr}`)).body.status, {
          timeout: 30_000,
        })
        .toBe("merged");

      const closedByMerge = (await api<IssueDto>(page, "GET", `/dbt/plan/issues/${mergeParent}`)).body;
      expect(closedByMerge.status).toBe("done");
      expect(closedByMerge.close_reason).toBe("completed");
      expect(closedByMerge.closed_by?.id).toBe(me.user_id);
      const closerName = closedByMerge.closed_by?.display_name ?? "";
      expect(closerName).not.toBe("");
      expect(closedByMerge.children.map((c) => [c.number, c.status])).toEqual([[mergeChild, "todo"]]);

      await page.goto(`/pipelines/${WS}/issues/EG-${mergeParent}`);
      await expect(page.locator('[data-name="state"]')).toHaveText("Closed");
      const mergeActivity = page.locator('[data-name="Activity"]');
      await expect(mergeActivity).toContainText(new RegExp(`${re(closerName)} closed this as completed in`));
      await expect(mergeActivity.getByRole("link", { name: `#${mergePr}` }).first()).toBeVisible();
      const mergeChildRow = page.locator(`[data-name="sub EG-${mergeChild}"]`);
      await expect(mergeChildRow).toContainText(`E2E merge sub ${RUN}`);
      await expect(mergeChildRow.getByRole("img", { name: "Open" })).toBeVisible();

      // ── 7. Reopen gives Todo ───────────────────────────────────────────────────────────────
      await page.getByRole("button", { name: "Reopen issue" }).click();
      await expect(page.locator('[data-name="state"]')).toHaveText("Open");
      const reopened = (await api<IssueDto>(page, "GET", `/dbt/plan/issues/${mergeParent}`)).body;
      expect(reopened.status).toBe("todo");
      expect(reopened.closed_by).toBeNull();
      expect(reopened.closed_at).toBeNull();

      // ── 8. A pull request merged by webhook: closed, unnamed, child stays open ────────────
      const hookIssueRes = await api<IssueDto>(page, "POST", "/dbt/plan/issues", { title: `E2E webhook ${RUN}` });
      const hookIssue = hookIssueRes.body.number;
      const hookChildRes = await api<IssueDto>(page, "POST", "/dbt/plan/issues", {
        title: `E2E webhook sub ${RUN}`,
        parent: hookIssue,
      });
      const hookChild = hookChildRes.body.number;
      const hookBranch = `e2e/hook-${RUN}`;
      pushBranch(repo, hookBranch);
      const hookPrRes = await api<ChangeRequestDto>(page, "POST", `/dbt/projects/${PID}/change-requests`, {
        branch: hookBranch,
        title: `E2E webhook close ${RUN}`,
        description: `Closes EG-${hookIssue}`,
      });
      expect(hookPrRes.status, JSON.stringify(hookPrRes.body)).toBe(201);
      const hookPr = hookPrRes.body.number;
      await stubMerge(hookPr, hookPrRes.body.head_sha);
      await deliverMerge(hookPr);

      const closedByHook = (await api<IssueDto>(page, "GET", `/dbt/plan/issues/${hookIssue}`)).body;
      expect(closedByHook.status).toBe("done");
      expect(closedByHook.close_reason).toBe("completed");
      expect(closedByHook.closed_by).toBeNull();
      expect(closedByHook.children.map((c) => [c.number, c.status])).toEqual([[hookChild, "todo"]]);

      await page.goto(`/pipelines/${WS}/issues/EG-${hookIssue}`);
      await expect(page.locator('[data-name="state"]')).toHaveText("Closed");
      const hookActivity = page.locator('[data-name="Activity"]');
      await expect(hookActivity).toContainText(`A pull request closed this issue as completed`);
      await expect(hookActivity.getByRole("link", { name: `#${hookPr}` }).first()).toBeVisible();
      await expect(hookActivity).not.toContainText("Deleted user");
      await expect(hookActivity).toContainText(`A pull request that will close this issue was linked`);
      await expect(page.locator(`[data-name="sub EG-${hookChild}"]`).getByRole("img", { name: "Open" })).toBeVisible();

      // ── 9. Closes EG-… inside a code block closes nothing ─────────────────────────────────
      const codeIssueRes = await api<IssueDto>(page, "POST", "/dbt/plan/issues", { title: `E2E code block ${RUN}` });
      const codeIssue = codeIssueRes.body.number;
      const codeBranch = `e2e/code-${RUN}`;
      pushBranch(repo, codeBranch);
      const codePrRes = await api<ChangeRequestDto>(page, "POST", `/dbt/projects/${PID}/change-requests`, {
        branch: codeBranch,
        title: `E2E code block PR ${RUN}`,
        description: "In a fence:\n\n```\nCloses EG-" + codeIssue + "\n```\n\nTalking about EG-" + codeIssue + ".",
      });
      expect(codePrRes.status, JSON.stringify(codePrRes.body)).toBe(201);
      const codePr = codePrRes.body.number;
      const codeAfterCreate = (await api<IssueDto>(page, "GET", `/dbt/plan/issues/${codeIssue}`)).body;
      expect(codeAfterCreate.pull_requests_count).toBe(0);
      expect(codeAfterCreate.pull_requests ?? []).toEqual([]);
      await stubMerge(codePr, codePrRes.body.head_sha);
      await deliverMerge(codePr);
      const codeAfterMerge = (await api<IssueDto>(page, "GET", `/dbt/plan/issues/${codeIssue}`)).body;
      expect(codeAfterMerge.status).toBe("todo");
      expect(codeAfterMerge.state).toBe("open");

      // ── 10. Link from both sides ──────────────────────────────────────────────────────────
      const linkIssueRes = await api<IssueDto>(page, "POST", "/dbt/plan/issues", { title: `E2E link ${RUN}` });
      const linkIssue = linkIssueRes.body.number;
      const linkBranch = `e2e/link-${RUN}`;
      pushBranch(repo, linkBranch);
      const linkPrTitle = `E2E link PR ${RUN}`;
      const linkPrRes = await api<ChangeRequestDto>(page, "POST", `/dbt/projects/${PID}/change-requests`, {
        branch: linkBranch,
        title: linkPrTitle,
        description: "No keyword in this description.",
      });
      expect(linkPrRes.status, JSON.stringify(linkPrRes.body)).toBe(201);
      const linkPr = linkPrRes.body.number;

      await page.goto(`/pipelines/${WS}/issues/EG-${linkIssue}`);
      const dev = page.locator('[data-name="Development"]');
      await expect(dev).toContainText("Create a branch for this issue or link a pull request.");
      await dev.getByRole("button", { name: "Edit development" }).click();
      await page.getByRole("menuitemcheckbox", { name: new RegExp(`#${linkPr}\\b`) }).click();
      await expect(dev.getByRole("link", { name: `#${linkPr} ${linkPrTitle}` })).toBeVisible();
      expect((await api<IssueDto>(page, "GET", `/dbt/plan/issues/${linkIssue}`)).body.pull_requests?.map((p) => [
        p.number,
        p.from_description,
      ])).toEqual([[linkPr, false]]);

      await page.goto(`/pipelines/${WS}/changes/${PID}/${linkPr}`);
      const prIssues = page.locator('[data-name="Linked issues"]');
      await expect(prIssues.getByRole("link", { name: `EG-${linkIssue} E2E link ${RUN}` })).toBeVisible();
      await expect(page.getByRole("region", { name: "Timeline" })).toContainText(
        "linked an issue that may be closed by this pull request",
      );
      await prIssues.getByRole("button", { name: `Unlink EG-${linkIssue}` }).click();
      await expect(prIssues).toContainText("No linked issues.");
      expect((await api<IssueDto>(page, "GET", `/dbt/plan/issues/${linkIssue}`)).body.pull_requests_count).toBe(0);

      await prIssues.getByRole("button", { name: "Link an issue" }).click();
      await page.getByRole("textbox", { name: "Search issues" }).fill(`EG-${linkIssue}`);
      await page.getByRole("button", { name: new RegExp(`EG-${linkIssue} E2E link ${RUN}`) }).click();
      await expect(prIssues.getByRole("link", { name: `EG-${linkIssue} E2E link ${RUN}` })).toBeVisible();
      await page.goto(`/pipelines/${WS}/issues/EG-${linkIssue}`);
      await expect(page.locator('[data-name="Development"]').getByRole("link", { name: `#${linkPr} ${linkPrTitle}` })).toBeVisible();

      // ── 10b. Create a branch from an issue, open its pull request, and the two are linked ──
      const branchIssueRes = await api<IssueDto>(page, "POST", "/dbt/plan/issues", { title: `E2E branch ${RUN}` });
      const branchIssue = branchIssueRes.body.number;
      const branchName = `${branchIssue}-e2e-branch-${RUN}`;
      await page.goto(`/pipelines/${WS}/issues/EG-${branchIssue}`);
      const branchDev = page.locator('[data-name="Development"]');
      await branchDev.getByRole("button", { name: "Create a branch" }).click();
      const branchDialog = page.getByRole("dialog", { name: "Create a branch" });
      await expect(branchDialog.getByLabel("Branch name")).toHaveValue(branchName);
      await branchDialog.getByRole("button", { name: "Create branch" }).click();
      await expect(branchDev.getByRole("button", { name: `Copy git command for ${branchName}` })).toBeVisible();
      const onHost = await page.request.get(`${STUB}/repos/${repo}/git/ref/heads/${branchName}`, {
        headers: { Authorization: "Bearer stub-token" },
      });
      expect(onHost.status(), await onHost.text()).toBe(200);
      // A new branch has nothing to merge yet: put a commit on it before opening the pull request.
      pushBranch(repo, branchName, true);
      await branchDev.getByRole("button", { name: "Create pull request" }).click();
      const prDialog = page.getByRole("dialog", { name: "Open a pull request" });
      await expect(prDialog.getByLabel("Description (optional)")).toHaveValue(`Closes EG-${branchIssue}`);
      await prDialog.getByRole("button", { name: "Create pull request" }).click();
      await page.waitForURL(new RegExp(`/changes/${PID}/\\d+$`));
      const branchPr = Number(/\/(\d+)$/.exec(page.url())![1]);
      await expect(
        page.locator('[data-name="Linked issues"]').getByRole("link", { name: `EG-${branchIssue} E2E branch ${RUN}` }),
      ).toBeVisible();
      const linkedByBranch = (await api<IssueDto & { branches: unknown[] }>(page, "GET", `/dbt/plan/issues/${branchIssue}`)).body;
      expect(linkedByBranch.pull_requests?.map((p) => p.number)).toEqual([branchPr]);
      expect(linkedByBranch.branches).toEqual([]);

      // ── 10c. New pull request from the list: the branch is searched on the host ───────────
      const listBranch = `e2e-list-${RUN}`;
      const listTitle = `E2E from the list ${RUN}`;
      pushBranch(repo, listBranch);
      await page.goto(`/pipelines/${WS}/changes`);
      await page.getByRole("button", { name: "New pull request" }).click();
      const listDialog = page.getByRole("dialog");
      await listDialog.getByLabel("Branch to merge").fill("e2e-list-");
      await listDialog.getByRole("button", { name: listBranch, exact: true }).click();
      await listDialog.getByLabel("Title").fill(listTitle);
      await listDialog.getByRole("button", { name: "Create pull request" }).click();
      await page.waitForURL(new RegExp(`/changes/${PID}/\\d+$`));
      const listNumber = Number(page.url().split("/").pop());
      await page.goto(`/pipelines/${WS}/changes`);
      const listRow = page.getByTestId(`cr-row-${listNumber}`);
      await expect(listRow).toContainText(listTitle);
      await expect(listRow).toContainText(`#${listNumber}`);
      await page.getByRole("textbox", { name: "Search" }).fill(`is:open ${RUN} list`);
      await page.getByRole("textbox", { name: "Search" }).press("Enter");
      await expect(listRow).toBeVisible();

      // ── 11. Reader sees no controls; a writer without dbt:cr:read sees only the count ─────
      const readerPage = await signInAs(browser, base, READER, USER_PASSWORD);
      await readerPage.goto(`/pipelines/${WS}/issues/EG-${hookIssue}`);
      await expect(readerPage.getByRole("heading", { level: 1 })).toContainText(`E2E webhook ${RUN}`);
      await expect(readerPage.locator('[data-name="state"]')).toHaveText("Closed");
      for (const name of [
        "Edit",
        "New issue",
        "Edit description",
        "Edit assignees",
        "Edit labels",
        "Edit type",
        "Edit milestone",
        "Edit parent",
        "Create sub-issue",
        "Add existing issue",
        "Comment",
        "Close issue",
        "Reopen issue",
        "More actions",
        "Edit development",
        "Assign yourself",
      ]) {
        await expect(readerPage.getByRole("button", { name, exact: true })).toHaveCount(0);
      }
      const readerDev = readerPage.locator('[data-name="Development"]');
      await expect(readerDev).toContainText("1 linked pull request");
      await expect(readerDev.getByRole("link")).toHaveCount(0);
      await expect(readerDev.getByRole("button")).toHaveCount(0);
      const readerMain = readerPage.locator("main");
      await expect(readerMain).toContainText("A pull request closed this issue as completed");
      await expect(readerMain).not.toContainText(`#${hookPr}`);
      await expect(readerMain).not.toContainText("Deleted user");
      await readerPage.context().close();

      const writerPage = await signInAs(browser, base, WRITER, USER_PASSWORD);
      await writerPage.goto(`/pipelines/${WS}/issues/EG-${hookIssue}`);
      await expect(writerPage.getByRole("heading", { level: 1 })).toContainText(`E2E webhook ${RUN}`);
      await expect(writerPage.getByRole("button", { name: "Edit", exact: true })).toBeVisible();
      await expect(writerPage.getByRole("button", { name: "New issue", exact: true })).toBeVisible();
      const writerDev = writerPage.locator('[data-name="Development"]');
      await expect(writerDev).toContainText("1 linked pull request");
      await expect(writerDev.getByRole("button", { name: "Edit development" })).toHaveCount(0);
      await expect(writerDev.getByRole("link")).toHaveCount(0);
      await writerPage.context().close();

      // ── 12. Another workspace gets not found ──────────────────────────────────────────────
      const maxDefault = Number(
        sql(
          `SELECT COALESCE(MAX(number), 0) FROM dbt.plan_issues WHERE workspace_id = (SELECT id FROM workspaces WHERE slug = '${sq(WS)}') AND deleted_at IS NULL`,
        ),
      );
      let otherNumber = Number(
        sql(
          `SELECT COALESCE(MAX(number), 0) FROM dbt.plan_issues WHERE workspace_id = (SELECT id FROM workspaces WHERE slug = '${sq(OTHER)}') AND deleted_at IS NULL`,
        ),
      );
      if (otherNumber <= maxDefault) {
        // Seed the other workspace's counter past the default workspace's highest number, so one
        // created issue is a number the default workspace does not have (and no write burst).
        sql(
          `INSERT INTO dbt.plan_workspaces (workspace_id, last_number) SELECT id, ${maxDefault} FROM workspaces WHERE slug = '${sq(OTHER)}' ON CONFLICT (workspace_id) DO UPDATE SET last_number = GREATEST(dbt.plan_workspaces.last_number, EXCLUDED.last_number)`,
        );
        const made = await api<IssueDto>(page, "POST", "/dbt/plan/issues", { title: `E2E other ${RUN}` }, OTHER);
        expect(made.status, JSON.stringify(made.body)).toBe(201);
        otherNumber = made.body.number;
      }
      expect(otherNumber).toBeGreaterThan(maxDefault);
      expect((await api(page, "GET", `/dbt/plan/issues/${otherNumber}`, undefined, OTHER)).status).toBe(200);
      expect((await api(page, "GET", `/dbt/plan/issues/${otherNumber}`)).status).toBe(404);
      await page.goto(`/pipelines/${WS}/issues/EG-${otherNumber}`);
      await expect(page.getByRole("heading", { name: "Issue not found" })).toBeVisible();
      await expect(page.getByRole("link", { name: "Back to issues" })).toHaveAttribute(
        "href",
        `/pipelines/${WS}/issues`,
      );

      // ── 13. Hostile comments of QA on the real page ───────────────────────────────────────
      const hostileRes = await api<IssueDto>(page, "POST", "/dbt/plan/issues", { title: `E2E hostile ${RUN}` });
      const hostileIssue = hostileRes.body.number;
      const hostileComments = [
        "<script>window.__pwned = 1</script>\n\n[bad](javascript:alert(1)) and ![tracker](https://tracker.example.invalid/p.png)\n\n<p>html block</p>",
        "    ```\n\n" + ">".repeat(2000) + "a",
        "- > ".repeat(2000) + "x",
        "a|".repeat(200) + "\n" + "-|".repeat(200) + "\n" + "x\n".repeat(300),
        "`x` ".repeat(2400),
        "``` a`b\n" + "- ".repeat(3000),
        [
          "# Nightly refund import runbook",
          "",
          "Use this checklist when the bank feed fails on Monday morning.",
          "",
          "- Level one: check the feed",
          "  - Level two: confirm the file arrived",
          "",
          "| a | b |",
          "|---|---|",
          "| 1 | 2 |",
          "",
          "```sh",
          "grep 'refund|charge' feed.csv | sort",
          'echo "a > b"',
          "```",
          "",
          "If the load still fails, tell the on-call engineer.",
        ].join("\n"),
      ];
      for (const body_md of hostileComments) {
        const posted = await api<Record<string, unknown>>(page, "POST", `/dbt/plan/issues/${hostileIssue}/comments`, {
          body_md,
        });
        expect(posted.status, JSON.stringify(posted.body)).toBe(201);
      }
      const external: string[] = [];
      const onRequest = (req: Request) => {
        const u = new URL(req.url());
        if ((u.protocol === "http:" || u.protocol === "https:") && u.origin !== base) external.push(req.url());
      };
      page.on("request", onRequest);
      await page.goto(`/pipelines/${WS}/issues/EG-${hostileIssue}`);
      await expect(page.locator('[data-page-title="page"]')).toContainText(`E2E hostile ${RUN}`);
      const activity = page.locator('[data-name="Activity"]');
      await expect(activity).toContainText("too many table cells to show as formatted Markdown");
      await expect(activity).toContainText("Nightly refund import runbook");
      const activityText = await activity.innerText();
      expect(activityText.split("nested too deeply to show as formatted Markdown").length - 1).toBeGreaterThanOrEqual(3);
      expect(activityText.split("too many table cells to show as formatted Markdown").length - 1).toBe(1);
      const hostileDom = await page.evaluate(() => {
        const root = document.querySelector('[data-name="Activity"]');
        if (!root) return null;
        const anchors = [...root.querySelectorAll("a")];
        return {
          pwned: (window as unknown as { __pwned?: number }).__pwned ?? null,
          imgs: root.querySelectorAll("img").length,
          scripts: root.querySelectorAll("script").length,
          badLinks: anchors.filter((a) => /javascript:/i.test(a.getAttribute("href") ?? "")).length,
          tracker: anchors.filter((a) => (a.getAttribute("href") ?? "").includes("tracker.example.invalid")).map((a) => a.getAttribute("rel")),
          tables: root.querySelectorAll("table").length,
          pre: root.querySelectorAll("pre").length,
        };
      });
      expect(hostileDom).not.toBeNull();
      expect(hostileDom!.pwned).toBeNull();
      expect(hostileDom!.imgs).toBe(0);
      expect(hostileDom!.scripts).toBe(0);
      expect(hostileDom!.badLinks).toBe(0);
      expect(hostileDom!.tables).toBeGreaterThanOrEqual(1);
      expect(hostileDom!.pre).toBeGreaterThanOrEqual(1);
      expect(hostileDom!.tracker).toHaveLength(1);
      for (const rel of hostileDom!.tracker) {
        expect(rel ?? "").toContain("noopener");
        expect(rel ?? "").toContain("noreferrer");
        expect(rel ?? "").toContain("nofollow");
      }
      page.off("request", onRequest);
      expect(external).toEqual([]);
      expect(pageErrors).toEqual([]);
    } finally {
      if (reviewerPage) await reviewerPage.context().close().catch(() => {});
    }
  });
});
