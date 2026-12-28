import { afterEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { toast, Toaster } from "sonner";
import type { OlderVersionColumn, RuleView } from "@/api/generated/model";
import { AuthContext } from "@/auth/useAuth";
import { CatalogTagEditor } from "@/components/access/CatalogTagEditor";
import { TooltipProvider } from "@/components/ui/tooltip";
import RulePage from "@/routes/governance/people/RulePage";
import { me, ok, serve, type Answer } from "@/routes/governance/engines/__tests__/engineHarness";
import { openArea, tag } from "@/routes/governance/classifications/__tests__/harness";

/**
 * A renamed column keeps its restrictions on its old name, because kept
 * snapshots are read under it. The screens that take such a restriction away
 * say so before, where the server can tell, and after.
 */
afterEach(() => {
  vi.unstubAllGlobals();
  // sonner keeps its toasts outside React, and these stay until closed.
  toast.dismiss();
});

const T = { timeout: 3000 };
const PII = tag({ id: "t-pii", key: "pii", name: "PII" });
const WRITER = me(["tag:read", "tag:manage", "policy:read", "policy:update", "catalog_registry:read", "catalog_registry:update"]);

const older = (over: Partial<OlderVersionColumn> = {}): OlderVersionColumn => ({
  catalog: "ice",
  schema: "sales",
  table: "orders",
  column: "email",
  reason: "restricted",
  snapshots: 3,
  newest_snapshot_at: "2026-12-20T12:00:00Z",
  same_column_now: false,
  renamed_to: "mail",
  ...over,
});
const answer = (columns: OlderVersionColumn[], checked = true, total = columns.length) => ({ checked, total, columns });

const RESOURCE_TAGS = "/warehouses/w-i/resource-tags?schema=sales&table=orders";
const assignment = (older_version?: OlderVersionColumn) => ({
  schema: "sales",
  table: "orders",
  column: "email",
  tag: PII,
  ...(older_version ? { older_version } : {}),
});

const usage = (inOlderVersions: boolean) => ({
  tag: { id: "t-pii", key: "pii", name: "PII" },
  data: {
    tables: [
      {
        catalogId: "c-i",
        catalogName: "ice",
        warehouseId: "w-i",
        schema: "sales",
        table: "orders",
        onTable: false,
        columns: ["email"],
        missingColumns: [{ column: "email", renamedTo: "mail", inOlderVersions }],
      },
    ],
    tableCount: 1,
    columnCount: 1,
    orphaned: 0,
  },
  bi: { readable: [], unreadable: { count: 0 }, deleted: 0, checked: 0, remaining: 0 },
});

function openWhereUsed(answers: Record<string, Answer> = {}, inOlderVersions = true) {
  const served = serve({
    "/tags": ok([PII]),
    "/classifications/t-pii/usage": ok(usage(inOlderVersions)),
    "/perm/rules": ok([]),
    [RESOURCE_TAGS]: ok([assignment(older())]),
    ...answers,
  });
  render(<Toaster />);
  openArea("/governance/classifications/t-pii", WRITER);
  return served;
}

const askRemove = async () => {
  await userEvent.click(await screen.findByRole("button", { name: "Remove PII from ice.sales.orders.email" }, T));
  return screen.findByRole("alertdialog");
};
const notice = (within_: HTMLElement) => within(within_).findByRole("group", { name: "Older versions" }, T);
/** The list shown once the write is done: the confirm, with its own, has closed. */
const report = () =>
  waitFor(() => {
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    return screen.getByRole("group", { name: "Older versions" });
  }, T);
const removeButton = (dialog: HTMLElement) => within(dialog).getByRole("button", { name: "Remove" });

describe("Where used: a name kept for older versions", () => {
  it("says the name is kept, and why, beside the rename", async () => {
    openWhereUsed();
    expect(await screen.findByText("Renamed to mail", undefined, T)).toBeInTheDocument();
    expect(screen.getByText("Kept for older versions")).toBeInTheDocument();
    expect(screen.getByText(/Older versions of the table are read under the name email/)).toHaveTextContent(
      "Keep it until they expire",
    );
  });

  it("says nothing of older versions for a name no kept snapshot has", async () => {
    openWhereUsed({}, false);
    expect(await screen.findByText("Renamed to mail", undefined, T)).toBeInTheDocument();
    expect(screen.queryByText("Kept for older versions")).not.toBeInTheDocument();
    expect(screen.queryByText(/Older versions of the table/)).not.toBeInTheDocument();
  });
});

describe("Remove classification: what older versions lose", () => {
  it("lists the column, its snapshots and its name today before removing", async () => {
    openWhereUsed();
    const box = await notice(await askRemove());
    expect(box).toHaveTextContent("ice.sales.orders.email");
    expect(box).toHaveTextContent("3 kept snapshots");
    expect(box).toHaveTextContent(new Date("2026-12-20T12:00:00Z").toLocaleDateString());
    expect(box).toHaveTextContent("Named mail today");
    expect(box).toHaveTextContent("Nothing on today's table shows that this name still protects them");
    expect(box).not.toHaveTextContent("today's data is shown too");
  });

  it("warns that today's data is shown too when it is still the same column", async () => {
    openWhereUsed({ [RESOURCE_TAGS]: ok([assignment(older({ same_column_now: true, renamed_to: null, snapshots: 1 }))]) });
    const box = await notice(await askRemove());
    expect(box).toHaveTextContent("today's data is shown too, not only older versions");
    expect(box).toHaveTextContent("1 kept snapshot,");
    expect(box).toHaveTextContent("Still the same column today");
  });

  it("leaves the dialog as it is when there is nothing to list", async () => {
    openWhereUsed({ [RESOURCE_TAGS]: ok([assignment()]) });
    const dialog = await askRemove();
    await waitFor(() => expect(removeButton(dialog)).toBeEnabled(), T);
    expect(within(dialog).queryByRole("group", { name: "Older versions" })).not.toBeInTheDocument();
  });

  it("says it is not known when the older versions could not be read", async () => {
    openWhereUsed({ [RESOURCE_TAGS]: { status: 500, body: { error: "boom" } } });
    const box = await notice(await askRemove());
    expect(box).toHaveTextContent("egret cannot tell whether kept snapshots");
  });

  it("shows what the removal's answer lists, after the dialog has closed", async () => {
    openWhereUsed({
      "DELETE /warehouses/w-i/resource-tags": ok({ ok: true, older_versions: answer([older()], true, 4) }),
    });
    const dialog = await askRemove();
    await waitFor(() => expect(removeButton(dialog)).toBeEnabled(), T);
    await userEvent.click(removeButton(dialog));
    const box = await report();
    expect(box).toHaveTextContent("ice.sales.orders.email");
    expect(box).toHaveTextContent("3 more are not listed");
    // The success message must not cover it.
    await waitFor(() => expect(box.closest("[data-sonner-toast]")).toHaveAttribute("data-front", "true"), T);
  });
});

const RULE: RuleView = {
  id: "r1",
  name: "Hash email",
  kind: { type: "mask", mask_type: "MASK_HASH" },
  selector: { type: "path", catalog_id: "c-i", schema: "sales", table: "orders", column: "email" },
  exempt: { include: [], exclude: [] },
  catalog_name: "ice",
};
const EFFECT = {
  kind: "mask",
  catalogs: [],
  tableCount: 1,
  columnCount: 1,
  enforcedBy: 0,
  exemptMembers: 0,
  exemptEveryone: false,
  alreadyMasked: [],
  truncated: false,
};

function openRulePage(answers: Record<string, Answer>) {
  const served = serve({ "/perm/rules": ok([RULE]), "/tags": ok([PII]), ...answers });
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  render(
    <QueryClientProvider client={qc}>
      <AuthContext.Provider value={{ me: WRITER, isLoading: false }}>
        <TooltipProvider>
          <Toaster />
          <MemoryRouter initialEntries={["/governance/rules/r1"]}>
            <Routes>
              <Route path="/governance/rules/:id" element={<RulePage />} />
              <Route path="*" element={<p>left</p>} />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </AuthContext.Provider>
    </QueryClientProvider>,
  );
  return served;
}

const askDelete = async () => {
  await userEvent.click(await screen.findByRole("button", { name: "Delete" }, T));
  return screen.findByRole("alertdialog");
};

describe("Rule page: deleting a mask", () => {
  it("lists the older versions first, and what the answer lists after", async () => {
    openRulePage({
      "/perm/rules/r1/effect": ok({ ...EFFECT, olderVersions: answer([older()]) }),
      "DELETE /perm/rules/r1": ok({ older_versions: answer([older({ column: "phone", renamed_to: null })]) }),
    });
    const dialog = await askDelete();
    expect(await notice(dialog)).toHaveTextContent("ice.sales.orders.email");
    await userEvent.type(within(dialog).getByRole("textbox"), "Hash email");
    await userEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
    await screen.findByText("left", undefined, T);
    const after = await report();
    expect(after).toHaveTextContent("ice.sales.orders.phone");
    expect(after).toHaveTextContent("Not in the table today under this name");
  });

  it("says it is not known when the server could not check", async () => {
    openRulePage({ "/perm/rules/r1/effect": ok({ ...EFFECT, olderVersions: answer([], false) }) });
    expect(await notice(await askDelete())).toHaveTextContent("egret cannot tell whether kept snapshots");
  });

  it("leaves the dialog as it is when no kept snapshot has the name", async () => {
    openRulePage({ "/perm/rules/r1/effect": ok({ ...EFFECT, olderVersions: answer([]) }) });
    const dialog = await askDelete();
    await userEvent.type(within(dialog).getByRole("textbox"), "Hash email");
    await waitFor(() => expect(within(dialog).getByRole("button", { name: "Delete" })).toBeEnabled(), T);
    expect(within(dialog).queryByRole("group", { name: "Older versions" })).not.toBeInTheDocument();
  });
});

describe("Browse tags: removing a classification", () => {
  const open = (answers: Record<string, Answer>) => {
    const served = serve({ "/tags": ok([PII]), ...answers });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <Toaster />
        <CatalogTagEditor warehouseId="w-i" schema="sales" table="orders" column="email" />
      </QueryClientProvider>,
    );
    return served;
  };

  it("asks first when older versions still have the column, then shows the answer's list", async () => {
    const { asked } = open({
      [RESOURCE_TAGS]: ok([assignment(older())]),
      "DELETE /warehouses/w-i/resource-tags": ok({ ok: true, older_versions: answer([older()]) }),
    });
    await userEvent.click(await screen.findByRole("button", { name: "Remove PII" }, T));
    const dialog = await screen.findByRole("alertdialog");
    expect(await notice(dialog)).toHaveTextContent("ice.sales.orders.email");
    expect(asked.filter((a) => a.startsWith("DELETE"))).toEqual([]);
    await userEvent.click(removeButton(dialog));
    expect(await report()).toHaveTextContent("ice.sales.orders.email");
    expect(asked.filter((a) => a.startsWith("DELETE"))).toHaveLength(1);
  });

  it("removes at once when there is nothing to list", async () => {
    const { asked } = open({
      [RESOURCE_TAGS]: ok([assignment()]),
      "DELETE /warehouses/w-i/resource-tags": ok({ ok: true, older_versions: answer([]) }),
    });
    await userEvent.click(await screen.findByRole("button", { name: "Remove PII" }, T));
    await waitFor(() => expect(asked.filter((a) => a.startsWith("DELETE"))).toHaveLength(1), T);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });
});
