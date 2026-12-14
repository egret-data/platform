import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { mockApi, noHScroll } from "./dbtMock";

/**
 * Designs (PR 22) in a real browser. The server has no Designs API yet, so this spec answers
 * `/api/ws/<ws>/dbt/**\/designs**` itself, on top of `mockApi`, from a tiny in-memory state that follows the
 * contract's state machine. Proves layout, the flow and the "hidden when absent" switch; proves nothing about
 * the real backend. Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite up (EGRET_E2E_BASE_URL).
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const PERMS = ["dbt:read", "dbt:cr:read", "dbt:cr:create", "dbt:design:read", "dbt:design:write", "dbt:design:approve"];
const U = { id: "u2", display_name: "Bo" };
const SHOTS = process.env.EGRET_E2E_SHOTS ?? `${process.env.HOME}/tmp-p22/shots`;

type D = { name: string; title: string; state: "draft" | "in_review" | "approved" | "rejected"; revision: number; body_md: string; reason: string | null };

async function mockDesigns(page: Page, designs: D[], opts: { absent?: number } = {}) {
  const item = (d: D) => ({
    project_id: "p1", project_name: "Shop", name: d.name, title: d.title, state: d.state, owners: [U], author: U, deadline: null, pipelines: [],
    change_request_count: 0, latest_change_request: null, current_revision: d.revision, approved_revision: d.state === "approved" ? d.revision : null,
    needs_my_decision: d.state === "in_review", updated_at: "2026-12-12T10:00:00Z", created_at: "2026-12-11T10:00:00Z",
  });
  const detail = (d: D) => ({
    ...item(d), body_md: d.body_md, content_sha: "sha", revision: d.revision, path: `docs/designs/${d.name}.md`, submitted_revision: null, submitted_by: null,
    approved_by: d.state === "approved" ? U : null, approved_at: null, rejected_reason: d.reason, rejected_by: d.reason ? U : null, rejected_at: null, change_requests: [],
    viewer: {
      can_edit: d.state === "draft" || d.state === "rejected", can_submit: d.state === "draft" || d.state === "rejected", can_withdraw: d.state === "in_review",
      can_decide: d.state === "in_review", can_reopen: d.state === "approved", can_delete: d.state === "draft", can_comment: true, why_not_edit: null, why_not_decide: null,
    },
  });
  await page.route(`**/api/ws/${WS}/dbt/**/designs**`, async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (opts.absent) return json({ error: "not found" }, opts.absent);
    const m = /\/designs\/([^/]+)(?:\/(\w+))?$/.exec(path);
    if (!m) {
      const counts = { draft: 0, in_review: 0, approved: 0, rejected: 0, needs_my_decision: 0 };
      for (const d of designs) counts[d.state]++;
      counts.needs_my_decision = counts.in_review;
      return json({ items: designs.map(item), next_cursor: null, counts });
    }
    const d = designs.find((x) => x.name === m[1]);
    if (!d) return json({ error: "no", code: "design_not_found" }, 404);
    if (req.method() === "POST" && m[2] === "approve") d.state = "approved";
    if (req.method() === "POST" && m[2] === "reject") { d.state = "rejected"; d.reason = JSON.parse(req.postData() ?? "{}").reason; }
    if (req.method() === "POST" && m[2] === "submit") d.state = "in_review";
    if (m[2] === "export") return json({ path: `docs/designs/${d.name}.md`, content_md: `---\ntitle: ${d.title}\nstate: ${d.state}\n---\n\n${d.body_md}\n`, file_sha: "sha", state: d.state });
    if (m[2] === "comments" || m[2] === "history") return json({ items: [], next_cursor: null });
    return json(detail(d));
  });
}

test.describe("Designs on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(60_000);

  const seed = (): D[] => [
    { name: "orders-daily", title: "Orders daily", state: "in_review", revision: 2, body_md: "## Goal\n\nDaily orders.", reason: null },
    { name: "revenue", title: "Revenue rollup", state: "draft", revision: 1, body_md: "## Goal\n\nRevenue.", reason: null },
  ];

  test("list, open a design in review and approve it", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
    await mockDesigns(page, seed());
    await page.goto(`/pipelines/${WS}/designs`);
    await expect(page.getByRole("heading", { name: "Designs" })).toBeVisible();
    await expect(page.getByText("1 design needs your decision.")).toBeVisible();
    expect(await noHScroll(page)).toBe(true);
    await page.getByRole("link", { name: "Orders daily" }).click();
    await expect(page.getByRole("heading", { name: "Orders daily" })).toBeVisible();
    await page.getByRole("button", { name: "Approve" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Approve" }).click();
    await expect(page.getByRole("status")).toContainText("Approved as version 2");
  });

  test("requesting changes needs a reason", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
    await mockDesigns(page, seed());
    await page.goto(`/pipelines/${WS}/designs/p1/orders-daily`);
    await page.getByRole("button", { name: "Request changes" }).click();
    const dlg = page.getByRole("dialog");
    await expect(dlg.getByRole("button", { name: "Request changes" })).toBeDisabled();
    await dlg.getByLabel("What needs to change?").fill("Add the grain");
    await dlg.getByRole("button", { name: "Request changes" }).click();
    await expect(page.getByText("Changes requested by Bo")).toBeVisible();
    await expect(page.getByText("Add the grain")).toBeVisible();
  });

  test("a server without the Designs API shows no trace: Designs stays Soon and the page is not found", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
    await mockDesigns(page, seed(), { absent: 404 });
    await page.goto(`/pipelines/${WS}/home`);
    await expect(page.getByRole("link", { name: /Designs/ })).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByText("Soon")).toBeVisible();
    await expect(page.getByRole("link", { name: /Designs/ })).not.toHaveAttribute("href", /.+/);
    await page.goto(`/pipelines/${WS}/designs`);
    await expect(page.getByText(/not found/i).first()).toBeVisible();
  });

  test("screenshots for the docs: list, each state, the CR card", async ({ page }) => {
    mkdirSync(SHOTS, { recursive: true });
    const server = new FakeDbtServer({ permissions: PERMS });
    server.seedChangeRequests();
    const designs: D[] = [
      { name: "orders-daily", title: "Orders daily", state: "in_review", revision: 2, body_md: "## Goal\n\nDaily orders per customer for finance.\n\n## Sources\n\n- `raw.orders`\n- `raw.customers`\n\n## Target models and grain\n\n`fct_orders`, one row per order.", reason: null },
      { name: "revenue", title: "Revenue rollup", state: "draft", revision: 1, body_md: "## Goal\n\nMonthly revenue by region.", reason: null },
      { name: "customers", title: "Customer 360", state: "approved", revision: 4, body_md: "## Goal\n\nOne row per customer with lifetime value.", reason: null },
      { name: "churn", title: "Churn signals", state: "rejected", revision: 3, body_md: "## Goal\n\nFlag customers likely to churn.", reason: "Add the grain of the target model and the refresh cadence." },
    ];
    await mockApi(page, server);
    await mockDesigns(page, designs);
    await page.clock.install({ time: new Date("2026-12-12T12:00:00Z") });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/pipelines/${WS}/designs`);
    await expect(page.getByRole("link", { name: "Orders daily" })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/designs-list.png` });
    for (const [name, title, file] of [["revenue", "Revenue rollup", "design-draft"], ["orders-daily", "Orders daily", "design-in-review"], ["customers", "Customer 360", "design-approved"], ["churn", "Churn signals", "design-rejected"]] as const) {
      await page.goto(`/pipelines/${WS}/designs/p1/${name}`);
      await expect(page.getByRole("heading", { name: title })).toBeVisible();
      await page.waitForTimeout(300);
      await page.screenshot({ path: `${SHOTS}/${file}.png` });
    }
    const cr = server.changeRequests.find((c) => c.number === 11)!;
    await page.goto(`/pipelines/${WS}/changes/p1/11`);
    const card = page.getByTestId("cr-design-card");
    await expect(card).toBeVisible();
    await expect(card.getByRole("button", { name: "Link a design" })).toBeVisible();
    await card.screenshot({ path: `${SHOTS}/cr-design-empty.png` });
    await card.getByRole("button", { name: "Link a design" }).click();
    await page.getByRole("dialog").screenshot({ path: `${SHOTS}/cr-design-picker.png` });
    await page.keyboard.press("Escape");
    (cr as unknown as { design: unknown }).design = { name: "customers", title: "Customer 360", state: "approved", project_id: "p1", approved_revision: 4, approved_by: U, approved_at: "2026-12-12T09:00:00Z" };
    await page.goto(`/pipelines/${WS}/changes/p1/11`);
    await expect(page.getByTestId("cr-design-card").getByText("Approved as version 4 by Bo.")).toBeVisible();
    await page.getByTestId("cr-design-card").screenshot({ path: `${SHOTS}/cr-design-linked.png` });
  });

  test("Export downloads the design as docs/designs/<name>.md", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: PERMS });
    await mockApi(page, server);
    await mockDesigns(page, [{ name: "orders-daily", title: "Orders daily", state: "approved", revision: 2, body_md: "## Goal\n\nDaily orders.", reason: null }]);
    await page.goto(`/pipelines/${WS}/designs/p1/orders-daily`);
    await expect(page.getByRole("heading", { name: "Orders daily" })).toBeVisible();
    const [dl] = await Promise.all([page.waitForEvent("download"), page.getByRole("button", { name: "Export" }).click()]);
    expect(dl.suggestedFilename()).toBe("orders-daily.md");
    const text = await (await import("node:fs/promises")).readFile((await dl.path())!, "utf8");
    expect(text).toContain("title: Orders daily");
    expect(text).toContain("Daily orders.");
    mkdirSync(SHOTS, { recursive: true });
    await page.screenshot({ path: `${SHOTS}/design-export.png` });
  });

  test("the Stage chip on the pipelines list reads In design, In review, Deployed, Failing", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: PERMS });
    await mockApi(page, server);
    await mockDesigns(page, []);
    const row = (name: string, stage: string | null, design: unknown, status = "not_deployed") => ({
      name, path: `pipelines/${name}.yml`, description: null, source: { ref: "release:12", sha: "9f3c2a1d0e" }, triggers: [{ kind: "manual" }], partition: null, pool: null,
      status, release_id: status === "not_deployed" ? null : "rel-12", last_run: null, partition_summary: [], error: null, design, stage,
    });
    const ref = (name: string, title: string, state: string) => ({ name, title, state, project_id: "p1", approved_revision: state === "approved" ? 1 : null, approved_by: null, approved_at: null });
    await page.route(`**/api/ws/${WS}/dbt/projects/*/pipelines?**`, (route) =>
      route.fulfill({
        status: 200, contentType: "application/json",
        body: JSON.stringify({
          items: [
            row("orders_daily", "designing", ref("orders-daily", "Orders daily", "approved")),
            row("revenue", "in_review", ref("revenue", "Revenue rollup", "in_review")),
            row("events_hourly", "deployed", ref("events", "Hourly events", "approved"), "ok"),
            row("daily_sales", "failing", null, "failing"),
            row("adhoc", null, null),
          ],
          next_cursor: null, summary: { failing: 1, running: 0, paused: 0, missing_partitions_7d: 0, backfills_running: 0 },
        }),
      }));
    await page.setViewportSize({ width: 1440, height: 800 });
    await page.goto(`/pipelines/${WS}`);
    const tr = (n: string) => page.getByTestId(`pipeline-${n}`);
    await expect(tr("orders_daily").getByText("In design")).toBeVisible();
    await expect(tr("revenue").getByText("In review")).toBeVisible();
    await expect(tr("events_hourly").getByText("Deployed")).toBeVisible();
    await expect(tr("daily_sales").getByText("Failing", { exact: true }).last()).toBeVisible();
    await expect(tr("adhoc").getByLabel("No stage")).toBeVisible();
    await expect(tr("orders_daily").getByRole("link", { name: "In design" })).toHaveAttribute("href", `/pipelines/${WS}/designs/p1/orders-daily`);
    mkdirSync(SHOTS, { recursive: true });
    await page.screenshot({ path: `${SHOTS}/pipelines-stage.png` });
  });
});
