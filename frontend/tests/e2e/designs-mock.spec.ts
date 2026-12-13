import { test, expect, type Page } from "@playwright/test";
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
});
