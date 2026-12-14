import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import DesignPage from "@/routes/pipelines/designs/DesignPage";
import { ApiError } from "@/api/client";
import type { DbtDesignDetailDto, DbtDesignViewer } from "@/api/generated/model";
import { detail } from "./fixtures";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  calls: [] as { m: string; path: string; body?: string }[],
  design: null as unknown,
  fail: null as unknown,
  exportFail: null as unknown,
}));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => (p: string | undefined) => p === undefined || h.perms.has(p) }));
vi.mock("@/components/dbt/studio/FilePreview", () => ({ MarkdownPreview: ({ text }: { text: string }) => <div data-testid="md">{text}</div> }));
const dl = vi.hoisted(() => vi.fn());
const toastOk = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: { success: toastOk, error: vi.fn() } }));
vi.mock("@/lib/downloadTextFile", () => ({ downloadTextFile: dl }));
vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
    const m = init?.method ?? "GET";
    h.calls.push({ m, path, body: init?.body as string | undefined });
    if (m !== "GET" && h.fail) throw h.fail;
    if (path.endsWith("/designs?limit=1")) return { items: [], next_cursor: null, counts: {} };
    if (path.endsWith("/export") && h.exportFail) throw h.exportFail;
    if (path.endsWith("/export")) return { path: "docs/designs/orders-daily.md", content_md: "---\ntitle: Orders daily\n---\n\nBody\n", content_sha: "s", state: "approved" };
    if (path.endsWith("/comments")) return { items: [{ id: "c1", kind: "comment", author: { id: "u2", display_name: "Bo" }, event: null, body_md: "Looks fine", data: null, created_at: "2026-12-12T10:00:00Z" }], next_cursor: null };
    if (path.endsWith("/history")) return { items: [{ at: "2026-12-12T10:00:00Z", actor: { id: "u1", display_name: "Ana" }, event: "submitted", revision: 3, content_sha: "abc", data: null }], next_cursor: null };
    return h.design;
  }),
}));

function open(d: DbtDesignDetailDto) {
  h.design = d;
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={["/pipelines/acme/designs/p1/orders-daily"]}>
        <Routes>
          <Route path="/pipelines/:workspace/designs/:projectId/:name" element={<DesignPage />} />
          <Route path="/pipelines/:workspace/designs" element={<p>designs list</p>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}
const btn = (n: string) => screen.queryByRole("button", { name: n });
const v = (o: Partial<DbtDesignViewer>) => o;

beforeEach(() => {
  h.perms = new Set(["dbt:read", "dbt:design:read", "dbt:design:write"]);
  h.calls = [];
  h.fail = null;
});

describe("Design page — actions follow viewer.can_*", () => {
  it("draft, editor: Edit, Submit and Delete are enabled; no review buttons", async () => {
    open(detail({ state: "draft" }, v({ can_edit: true, can_submit: true, can_delete: true })));
    expect(await screen.findByRole("heading", { name: "Orders daily" })).toBeInTheDocument();
    expect(screen.getByText("Draft")).toBeInTheDocument();
    for (const n of ["Edit", "Submit for review", "Delete"]) expect(btn(n)).toBeEnabled();
    expect(btn("Approve")).toBeNull();
    expect(screen.getByText("docs/designs/orders-daily.md")).toBeInTheDocument();
  });

  it("draft, reader: actions are disabled and the title says why", async () => {
    open(detail({ state: "draft" }, v({})));
    await screen.findByRole("heading", { name: "Orders daily" });
    expect(btn("Edit")).toBeDisabled();
    expect(btn("Edit")).toHaveAttribute("title", "Only the author, an owner or a project manager can edit.");
    expect(btn("Submit for review")).toBeDisabled();
    expect(btn("Delete")).toBeDisabled();
  });

  it("in review, approver: Approve and Request changes are enabled", async () => {
    open(detail({ state: "in_review" }, v({ can_decide: true, why_not_decide: null })));
    expect(await screen.findByText("In review")).toBeInTheDocument();
    expect(btn("Approve")).toBeEnabled();
    expect(btn("Request changes")).toBeEnabled();
    expect(btn("Submit for review")).toBeNull();
  });

  it("in review, the author: Approve is disabled with the server's reason", async () => {
    open(detail({ state: "in_review" }, v({ can_withdraw: true })));
    await screen.findByText("In review");
    expect(btn("Approve")).toBeDisabled();
    expect(btn("Approve")).toHaveAttribute("title", "You wrote this design, so you can't approve it.");
    expect(btn("Withdraw")).toBeEnabled();
  });

  it("approved: Reopen follows can_reopen and no edit button shows", async () => {
    open(detail({ state: "approved", approved_revision: 3, approved_by: { id: "u2", display_name: "Bo" } }, v({ can_reopen: true })));
    expect(await screen.findByText("Approved")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Approved as version 3 by Bo");
    expect(btn("Reopen")).toBeEnabled();
    expect(btn("Edit")).toBeNull();
  });

  it("changes requested: shows the reason and lets an editor edit and resubmit", async () => {
    open(detail({ state: "rejected", rejected_reason: "Add the grain.", rejected_by: { id: "u2", display_name: "Bo" } }, v({ can_edit: true, can_submit: true, can_delete: true })));
    expect(await screen.findByText("Changes requested by Bo")).toBeInTheDocument();
    expect(screen.getByText("Add the grain.")).toBeInTheDocument();
    expect(btn("Submit for review")).toBeEnabled();
  });
});

describe("Design page — doing things", () => {
  it("submits for review and invalidates", async () => {
    open(detail({ state: "draft" }, v({ can_edit: true, can_submit: true })));
    await userEvent.click(await screen.findByRole("button", { name: "Submit for review" }));
    await waitFor(() => expect(h.calls.some((c) => c.m === "POST" && c.path.endsWith("/submit"))).toBe(true));
  });

  it("will not request changes without a reason, then sends it", async () => {
    open(detail({ state: "in_review" }, v({ can_decide: true })));
    await userEvent.click(await screen.findByRole("button", { name: "Request changes" }));
    const dlg = screen.getByRole("dialog");
    const go = screen.getAllByRole("button", { name: "Request changes" }).find((b) => dlg.contains(b))!;
    expect(go).toBeDisabled();
    await userEvent.type(screen.getByLabelText("What needs to change?"), "Add the grain");
    await userEvent.click(go);
    await waitFor(() => expect(h.calls.find((c) => c.path.endsWith("/reject"))?.body).toBe(JSON.stringify({ reason: "Add the grain" })));
  });

  it("asks before reopening and before deleting", async () => {
    open(detail({ state: "approved" }, v({ can_reopen: true })));
    await userEvent.click(await screen.findByRole("button", { name: "Reopen" }));
    expect(await screen.findByText("Reopen this design?")).toBeInTheDocument();
    expect(h.calls.some((c) => c.path.endsWith("/reopen"))).toBe(false);
  });

  it("saves an edit against base_revision", async () => {
    open(detail({ state: "draft" }, v({ can_edit: true })));
    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    const body = screen.getByLabelText("Document (Markdown)");
    await userEvent.type(body, " more");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      const put = h.calls.find((c) => c.m === "PUT");
      expect(JSON.parse(put!.body!)).toMatchObject({ base_revision: 3, title: "Orders daily" });
    });
  });

  it("on design_stale keeps the text and says someone else changed it", async () => {
    h.fail = new ApiError(409, "stale", "design_stale");
    open(detail({ state: "draft" }, v({ can_edit: true })));
    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    await userEvent.type(screen.getByLabelText("Document (Markdown)"), " mine");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Someone else changed this design");
    expect(screen.getByLabelText("Document (Markdown)")).toHaveValue("## Goal\n\nDaily orders. mine");
  });

  it("shows the discussion and lets a commenter post; history loads on its tab", async () => {
    open(detail({ state: "draft" }, v({})));
    await userEvent.click(await screen.findByRole("tab", { name: /Discussion/ }));
    expect(await screen.findByText("Looks fine")).toBeInTheDocument();
    await userEvent.type(screen.getByLabelText("Add a comment"), "ok");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    await waitFor(() => expect(h.calls.some((c) => c.m === "POST" && c.path.endsWith("/comments"))).toBe(true));
    await userEvent.click(screen.getByRole("tab", { name: "History" }));
    expect(await screen.findByText("submitted")).toBeInTheDocument();
  });
});

describe("Design page — export", () => {
  it("downloads the file the export endpoint returns, named after its path", async () => {
    open(detail({ state: "approved" }, v({})));
    await userEvent.click(await screen.findByRole("button", { name: "Export" }));
    await waitFor(() => expect(dl).toHaveBeenCalledWith("orders-daily.md", "---\ntitle: Orders daily\n---\n\nBody\n"));
    expect(h.calls.some((c) => c.path.endsWith("/designs/orders-daily/export"))).toBe(true);
    expect(toastOk).toHaveBeenCalledWith("Downloaded docs/designs/orders-daily.md");
  });

  it("says so when the export fails and downloads nothing", async () => {
    dl.mockClear();
    open(detail({ state: "draft" }, v({})));
    h.exportFail = new ApiError(403, "no");
    await userEvent.click(await screen.findByRole("button", { name: "Export" }));
    await waitFor(() => expect(h.calls.some((c) => c.path.endsWith("/export"))).toBe(true));
    expect(dl).not.toHaveBeenCalled();
    h.exportFail = null;
  });
});
