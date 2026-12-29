import { afterEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { toast, Toaster } from "sonner";
import type { OlderName, OlderVersionColumn, RuleView } from "@/api/generated/model";
import { AuthContext } from "@/auth/useAuth";
import { OlderNamesNotice } from "@/components/access/OlderNamesNotice";
import { CatalogTagEditor } from "@/components/access/CatalogTagEditor";
import { TooltipProvider } from "@/components/ui/tooltip";
import GrantPage from "@/routes/governance/people/GrantPage";
import RulePage from "@/routes/governance/people/RulePage";
import { me, ok, serve, type Answer } from "@/routes/governance/engines/__tests__/engineHarness";
import { openArea, tag } from "@/routes/governance/classifications/__tests__/harness";

/**
 * A restriction on a renamed column is written, changed or removed: the screens
 * say what became of it on the names older versions have for the column.
 */
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  // sonner keeps its toasts outside React, and these stay until closed.
  toast.dismiss();
});

const T = { timeout: 3000 };
const PII = tag({ id: "t-pii", key: "pii", name: "PII" });
const WRITER = me(["tag:read", "tag:manage", "policy:read", "policy:update", "catalog_registry:read", "catalog_registry:update"]);

const RULE: RuleView = {
  id: "r1",
  name: "Hash pay",
  kind: { type: "mask", mask_type: "MASK_HASH" },
  selector: { type: "path", catalog_id: "c-i", schema: "sales", table: "orders", column: "pay" },
  exempt: { include: [], exclude: [] },
  catalog_name: "ice",
};
const GRANT = {
  id: "g1",
  effect: "deny",
  actions: ["read"],
  scope: { catalog_id: "c-i", schema: "sales", table: "orders", column: "pay" },
  principals: { include: [{ kind: "role", ref: "analyst" }], exclude: [] },
  origin: { type: "explicit" },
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
  olderVersions: { checked: true, total: 0, columns: [] },
};

function openPage(url: string, answers: Record<string, Answer>) {
  serve({ "/perm/rules": ok([RULE]), "/perm/grants": ok([GRANT]), "/tags": ok([PII]), "/perm/rules/r1/effect": ok(EFFECT), ...answers });
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  render(
    <QueryClientProvider client={qc}>
      <AuthContext.Provider value={{ me: WRITER, isLoading: false }}>
        <TooltipProvider>
          <Toaster />
          <MemoryRouter initialEntries={[url]}>
            <Routes>
              <Route path="/governance/rules/:id" element={<RulePage />} />
              <Route path="/governance/grants/:id" element={<GrantPage />} />
              <Route path="*" element={<p>left</p>} />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </AuthContext.Provider>
    </QueryClientProvider>,
  );
}

async function deleteRule(older_names: OlderName[], older_versions?: unknown) {
  openPage("/governance/rules/r1", { "DELETE /perm/rules/r1": ok({ older_names, ...(older_versions ? { older_versions } : {}) }) });
  await userEvent.click(await screen.findByRole("button", { name: "Delete" }, T));
  const dialog = await screen.findByRole("alertdialog");
  await userEvent.type(within(dialog).getByRole("textbox"), "Hash pay");
  await waitFor(() => expect(within(dialog).getByRole("button", { name: "Delete" })).toBeEnabled(), T);
  await userEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
}

/** The message raised after the write, once the confirm has closed. */
const message = () =>
  waitFor(() => {
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    return screen.getByRole("group", { name: "Older names" });
  }, T);
const toastOf = (el: HTMLElement) => el.closest("[data-sonner-toast]") as HTMLElement;

describe("what a write says of the older names", () => {
  it("one message for several columns, asking for attention until closed, with a link to each rule left", async () => {
    const warning = vi.spyOn(toast, "warning");
    await deleteRule([
      { column: "salary", outcome: "kept", id: "r2" },
      { column: "salary", outcome: "kept", id: "r3" },
      { column: "wage", outcome: "kept", id: "r4" },
    ]);
    const box = await message();
    expect(box).toHaveTextContent("Still restricted on salary, wage. Remove it there too if you mean to.");
    const links = within(box).getAllByRole("link");
    expect(links.map((l) => [l.getAttribute("href"), l.getAttribute("target"), l.textContent])).toEqual([
      ["/governance/rules/r2", "_blank", "Open the rule on salary (new tab)"],
      ["/governance/rules/r3", "_blank", "Open the rule on salary (2) (new tab)"],
      ["/governance/rules/r4", "_blank", "Open the rule on wage (new tab)"],
    ]);
    expect(toastOf(box)).toHaveAttribute("data-type", "warning");
    expect(warning).toHaveBeenCalledWith("Older versions", expect.objectContaining({
      duration: Infinity,
      closeButton: true,
      descriptionClassName: expect.stringContaining("overflow-y-auto"),
    }));
    expect(screen.getAllByRole("group", { name: "Older names" })).toHaveLength(1);
  });

  it.each<[OlderName["outcome"], string]>([
    ["differs", "Not changed on salary. Check what restricts it."],
    ["in_use", "Left as it is on salary: another column has this name today, and what is on it is not as strict."],
    ["other_mask", "Another mask stays on salary. Older versions are read under that one."],
    ["unknown", "egret cannot tell what other names older versions of the table have for salary. Check what restricts it."],
  ])("%s asks for attention", async (outcome, sentence) => {
    const warning = vi.spyOn(toast, "warning");
    await deleteRule([{ column: "salary", outcome }]);
    const box = await message();
    expect(box).toHaveTextContent(sentence);
    expect(within(box).queryByRole("link")).not.toBeInTheDocument();
    expect(warning).toHaveBeenCalledWith("Older versions", expect.objectContaining({ duration: Infinity }));
  });

  it.each<[OlderName["outcome"], string]>([
    ["covered", "Also restricted on salary."],
    ["updated", "Also changed on salary."],
  ])("%s is plain news", async (outcome, sentence) => {
    const warning = vi.spyOn(toast, "warning");
    const info = vi.spyOn(toast, "info");
    await deleteRule([{ column: "salary", outcome, id: "r2" }]);
    const box = await message();
    expect(box).toHaveTextContent(sentence);
    expect(within(box).getByRole("link")).toHaveAttribute("href", "/governance/rules/r2");
    expect(toastOf(box)).toHaveAttribute("data-type", "info");
    expect(info).toHaveBeenCalledWith("Older versions", expect.not.objectContaining({ duration: Infinity }));
    expect(warning).not.toHaveBeenCalled();
  });

  it("says both the lost older versions and the older names in one message", async () => {
    const column: OlderVersionColumn = {
      catalog: "ice", schema: "sales", table: "orders", column: "pay", reason: "restricted",
      snapshots: 2, newest_snapshot_at: "2026-12-20T12:00:00Z", same_column_now: false,
    };
    await deleteRule([{ column: "salary", outcome: "covered" }], { checked: true, total: 1, columns: [column] });
    const box = await message();
    const lost = within(toastOf(box)).getByRole("group", { name: "Older versions" });
    expect(lost).toHaveTextContent("ice.sales.orders.pay");
    expect(toastOf(box)).toHaveAttribute("data-type", "warning");
  });

  it("never advises removing from a name a column has today, beside one no column has", async () => {
    await deleteRule([
      { column: "email", outcome: "kept", id: "r2", column_in_use: true },
      { column: "salary", outcome: "kept", id: "r3" },
    ]);
    const box = await message();
    expect(within(box).getByText(/restricted on salary/).textContent).toBe(
      "Still restricted on salary. Remove it there too if you mean to.",
    );
    expect(within(box).getByText(/restricted on email/).textContent).toBe(
      "Still restricted on email. A column of the table has this name today, and the restriction protects that column. Leave it unless you mean to unprotect that column.",
    );
    expect(within(box).getByRole("link", { name: "Open the rule on email (new tab)" })).toBeInTheDocument();
    expect(toastOf(box)).toHaveAttribute("data-type", "warning");
  });

  it.each([
    [false, "Still restricted on email, mail. Columns of the table have these names today, and the restriction protects those columns. Leave it unless you mean to unprotect those columns."],
    [true, "Will stay restricted on email, mail. Columns of the table have these names today, and the restriction protects those columns. Leave it unless you mean to unprotect those columns."],
  ])("several names columns have today (preview: %s)", (preview, sentence) => {
    render(
      <OlderNamesNotice
        preview={preview}
        names={[
          { column: "email", outcome: "kept", column_in_use: true },
          { column: "mail", outcome: "kept", column_in_use: true },
        ]}
      />,
    );
    const box = screen.getByRole("group", { name: "Older names" });
    expect(box).toHaveTextContent(sentence);
    expect(box).not.toHaveTextContent(/Remove it/);
  });

  it("a deleted grant links to the grant left", async () => {
    openPage("/governance/grants/g1", { "DELETE /perm/grants/g1": ok({ older_names: [{ column: "salary", outcome: "kept", id: "g2" }] }) });
    await userEvent.click(await screen.findByRole("button", { name: "Delete" }, T));
    const dialog = await screen.findByRole("alertdialog");
    await userEvent.type(within(dialog).getByRole("textbox"), "delete");
    await userEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
    const box = await message();
    expect(within(box).getByRole("link", { name: "Open the grant on salary (new tab)" })).toHaveAttribute("href", "/governance/grants/g2");
  });
});

const RESOURCE_TAGS = "/warehouses/w-i/resource-tags?schema=sales&table=orders";
const assignment = (over: Record<string, unknown> = {}) => ({ schema: "sales", table: "orders", column: "pay", tag: PII, ...over });
const DELETE_TAG = "DELETE /warehouses/w-i/resource-tags";
const NO_OLDER = { checked: true, total: 0, columns: [] };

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
        columns: ["pay", "salary"],
        missingColumns: [{ column: "salary", renamedTo: "pay", inOlderVersions }],
      },
    ],
    tableCount: 1,
    columnCount: 2,
    orphaned: 0,
  },
  bi: { readable: [], unreadable: { count: 0 }, deleted: 0, checked: 0, remaining: 0 },
});

function openClassification(answers: Record<string, Answer> = {}, inOlderVersions = true) {
  const served = serve({
    "/tags": ok([PII]),
    "/classifications/t-pii/usage": ok(usage(inOlderVersions)),
    "/perm/rules": ok([]),
    [RESOURCE_TAGS]: ok([assignment({ checked: false })]),
    ...answers,
  });
  render(<Toaster />);
  openArea("/governance/classifications/t-pii", WRITER);
  return served;
}

const UNKNOWN = "egret cannot tell whether kept snapshots";

describe("Remove classification: a catalog egret cannot read", () => {
  const ask = async () => {
    await userEvent.click(await screen.findByRole("button", { name: "Remove PII from ice.sales.orders.pay" }, T));
    const dialog = await screen.findByRole("alertdialog");
    await waitFor(() => expect(within(dialog).getByRole("button", { name: "Remove" })).toBeEnabled(), T);
    return dialog;
  };

  it("says it is not known before the removal, then what the answer keeps", async () => {
    const { asked } = openClassification({
      [DELETE_TAG]: ok({ ok: true, older_versions: NO_OLDER, older_names: [{ column: "salary", outcome: "kept" }] }),
    });
    const dialog = await ask();
    expect(within(dialog).getByRole("group", { name: "Older versions" })).toHaveTextContent(UNKNOWN);
    expect(asked.filter((a) => a.startsWith("DELETE"))).toEqual([]);
    await userEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    const box = await message();
    expect(box).toHaveTextContent("Still restricted on salary. Remove it there too if you mean to.");
    expect(within(box).queryByRole("link")).not.toBeInTheDocument();
  });

  it("does not advise removing from the name today's column has", async () => {
    openClassification({
      [DELETE_TAG]: ok({ ok: true, older_versions: NO_OLDER, older_names: [{ column: "email", outcome: "kept", column_in_use: true }] }),
    });
    await userEvent.click(within(await ask()).getByRole("button", { name: "Remove" }));
    const box = await message();
    expect(box).toHaveTextContent("Leave it unless you mean to unprotect that column.");
    expect(box).not.toHaveTextContent(/Remove it/);
  });

  it("stays quiet when the server looked and found nothing", async () => {
    openClassification({ [RESOURCE_TAGS]: ok([assignment({ checked: true })]) });
    const dialog = await ask();
    expect(within(dialog).queryByRole("group", { name: "Older versions" })).not.toBeInTheDocument();
  });
});

describe("Browse tags: a catalog egret cannot read", () => {
  const open = (answers: Record<string, Answer>, column: string | null = "pay") => {
    const served = serve({ "/tags": ok([PII]), [DELETE_TAG]: ok({ ok: true, older_versions: NO_OLDER }), ...answers });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <CatalogTagEditor warehouseId="w-i" schema="sales" table="orders" column={column ?? undefined} />
      </QueryClientProvider>,
    );
    return served;
  };
  const deletes = (asked: string[]) => asked.filter((a) => a.startsWith("DELETE"));

  it("asks first, saying it is not known", async () => {
    const { asked } = open({ [RESOURCE_TAGS]: ok([assignment({ checked: false })]) });
    await userEvent.click(await screen.findByRole("button", { name: "Remove PII" }, T));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveAccessibleDescription("egret cannot tell whether older versions of the table still have this column.");
    expect(within(dialog).getByRole("group", { name: "Older versions" })).toHaveTextContent(UNKNOWN);
    expect(deletes(asked)).toEqual([]);
    await userEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(deletes(asked)).toHaveLength(1), T);
  });

  it("removes a table's classification at once: a table has no older column name", async () => {
    const { asked } = open({ [RESOURCE_TAGS]: ok([assignment({ column: "", checked: false })]) }, null);
    await userEvent.click(await screen.findByRole("button", { name: "Remove PII" }, T));
    await waitFor(() => expect(deletes(asked)).toHaveLength(1), T);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });
});

describe("Delete a classification: the names kept for older versions", () => {
  const ask = async () => {
    await userEvent.click(await screen.findByRole("button", { name: "Delete" }, T));
    const dialog = await screen.findByRole("alertdialog");
    await waitFor(() => expect(dialog).toHaveTextContent("2 columns"), T);
    return dialog;
  };

  it("says older versions lose its protection too, naming the columns", async () => {
    openClassification();
    expect(await ask()).toHaveTextContent(
      "Older versions of the table lose its protection too, under the names kept for them: ice.sales.orders.salary.",
    );
  });

  it("says nothing of them for a name no kept snapshot has", async () => {
    openClassification({}, false);
    expect(await ask()).not.toHaveTextContent(/older versions/i);
  });
});
