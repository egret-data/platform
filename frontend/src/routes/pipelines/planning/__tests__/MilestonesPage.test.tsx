import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { DbtPlanningMilestone } from "@/api/generated/model";
import MilestonesPage from "../MilestonesPage";
import { MILESTONES, milestone, milestoneList } from "./planData";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  calls: [] as { method: string; path: string; body: unknown }[],
  reply: (_method: string, _path: string, _body: unknown): unknown => undefined,
}));

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (perm: string | readonly string[] | undefined) => {
    if (perm === undefined) return true;
    return typeof perm === "string" ? h.perms.has(perm) : perm.some((p) => h.perms.has(p));
  },
  useWorkspaceFeatures: () => ["dbt"],
}));

vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
    const method = (init?.method ?? "GET").toUpperCase();
    const raw = init?.body;
    const body = typeof raw === "string" ? JSON.parse(raw) : undefined;
    h.calls.push({ method, path, body });
    const r = h.reply(method, path, body);
    if (r instanceof Error) throw r;
    return await r;
  }),
}));

const clone = <T,>(value: T): T => JSON.parse(JSON.stringify(value)) as T;

let milestones: DbtPlanningMilestone[];
let nextId: number;

function defaults(method: string, path: string, body: unknown): unknown {
  const url = new URL(path, "http://x");
  const p = url.pathname;
  if (method === "GET" && p === "/ws/acme/dbt/plan/milestones") {
    const state = url.searchParams.get("state") ?? "open";
    const items = state === "all" ? milestones : milestones.filter((m) => m.closed === (state === "closed"));
    return milestoneList(
      clone(items),
      milestones.filter((m) => !m.closed).length,
      milestones.filter((m) => m.closed).length,
    );
  }
  if (method === "POST" && p === "/ws/acme/dbt/plan/milestones") {
    const input = (body ?? {}) as { title: string; description?: string | null; due_date?: string | null };
    const created = milestone({
      id: `new-${nextId++}`,
      title: input.title,
      description: input.description ?? "",
      due_date: input.due_date ?? null,
      open_issues: 0,
      closed_issues: 0,
    });
    milestones.push(created);
    return clone(created);
  }
  const one = /^\/ws\/acme\/dbt\/plan\/milestones\/([^/]+)$/.exec(p);
  if (one) {
    const found = milestones.find((m) => m.id === one[1]);
    if (!found) return new ApiError(404, "No such milestone", "not_found");
    if (method === "PATCH") {
      const input = (body ?? {}) as { title?: string | null; description?: string | null; due_date?: string | null; closed?: boolean | null };
      if (input.title !== undefined) found.title = input.title ?? found.title;
      if (input.description !== undefined) found.description = input.description ?? "";
      if (input.due_date !== undefined) found.due_date = input.due_date;
      if (input.closed !== undefined) found.closed = input.closed ?? found.closed;
      return clone(found);
    }
    if (method === "DELETE") {
      milestones = milestones.filter((m) => m.id !== found.id);
      return undefined;
    }
  }
  return new ApiError(404, "not found", "not_found");
}

function renderPage() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: 0 }, mutations: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/pipelines/acme/milestones"]}>
        <Routes>
          <Route path="/pipelines/:workspace/milestones" element={<MilestonesPage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const row = (title: string) => {
  const el = document.querySelector(`[data-name="milestone ${title}"]`);
  expect(el, title).not.toBeNull();
  return el as HTMLElement;
};
const writes = () => h.calls.filter((c) => c.method !== "GET");

beforeEach(() => {
  h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
  h.calls = [];
  milestones = clone(MILESTONES);
  nextId = 1;
  h.reply = (method, path, body) => defaults(method, path, body);
});

afterEach(() => {
  vi.useRealTimers();
});

describe("Milestones", () => {
  it("rows: title opens the search with milestone: and quoting, due dates in words, progress with 0 issues is 0%", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date(2026, 11, 30, 23, 30, 0));
    milestones = [
      milestone({
        id: "m-today",
        title: "Ship v2",
        due_date: "2026-12-30",
        description: "Ready for launch",
        open_issues: 4,
        closed_issues: 1,
      }),
      milestone({ id: "m-past", title: "Old one", due_date: "2026-12-29", open_issues: 0, closed_issues: 3 }),
      milestone({ id: "m-none", title: "No dates", due_date: null, open_issues: 0, closed_issues: 0 }),
      milestone({ id: "m-next", title: "Next year", due_date: "2027-01-31", open_issues: 2, closed_issues: 2 }),
    ];
    renderPage();
    expect(await screen.findByRole("heading", { level: 1, name: "Milestones" })).toBeInTheDocument();
    await screen.findByRole("link", { name: "Ship v2" });
    const today = row("Ship v2");
    expect(within(today).getByRole("link", { name: "Ship v2" })).toHaveAttribute(
      "href",
      `/pipelines/acme/issues?q=${encodeURIComponent('is:open milestone:"Ship v2"')}`,
    );
    expect(within(today).getByText("Due by December 30")).toBeInTheDocument();
    expect(within(today).queryByText(/Past due/)).not.toBeInTheDocument();
    expect(within(today).getByText("Ready for launch")).toBeInTheDocument();
    const bar = within(today).getByRole("progressbar", { name: "Ship v2 progress" });
    expect(bar).toHaveAttribute("aria-valuenow", "20");
    expect(bar.firstElementChild).toHaveStyle({ width: "20%" });
    expect(today).toHaveTextContent("20% complete · 4 open · 1 closed");

    const past = row("Old one");
    expect(within(past).getByText("Past due by 1 day")).toBeInTheDocument();
    expect(within(past).queryByText(/Due by/)).not.toBeInTheDocument();
    expect(past).toHaveTextContent("100% complete · 0 open · 3 closed");

    const none = row("No dates");
    expect(within(none).queryByText(/Due by|Past due/)).not.toBeInTheDocument();
    expect(within(none).getByRole("progressbar", { name: "No dates progress" })).toHaveAttribute("aria-valuenow", "0");
    expect(none).toHaveTextContent("0% complete · 0 open · 0 closed");
    expect(within(none).queryByText(/NaN/)).not.toBeInTheDocument();

    const next = row("Next year");
    expect(within(next).getByText("Due by January 31")).toBeInTheDocument();
    expect(next).toHaveTextContent("50% complete · 2 open · 2 closed");
  });

  it("Open and Closed tabs with counts ask the server for that state", async () => {
    const user = userEvent.setup();
    milestones = [
      milestone({ id: "m-open", title: "Open one", open_issues: 3, closed_issues: 1 }),
      milestone({ id: "m-closed", title: "Closed one", closed: true, open_issues: 0, closed_issues: 2 }),
    ];
    renderPage();
    await screen.findByRole("heading", { level: 1, name: "Milestones" });
    expect(await screen.findByRole("button", { name: /^Open\s+1$/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Closed\s+1$/ })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Open one" })).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Closed one" })).not.toBeInTheDocument();
    expect(new URL(h.calls[0]!.path, "http://x").searchParams.get("state")).toBe("open");

    await user.click(screen.getByRole("button", { name: /^Closed\s+1$/ }));
    expect(await screen.findByRole("link", { name: "Closed one" })).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Open one" })).not.toBeInTheDocument();
    expect(
      h.calls.some(
        (c) =>
          c.method === "GET" &&
          new URL(c.path, "http://x").pathname === "/ws/acme/dbt/plan/milestones" &&
          new URL(c.path, "http://x").searchParams.get("state") === "closed",
      ),
    ).toBe(true);
    await user.click(screen.getByRole("button", { name: /^Open\s+1$/ }));
    expect(await screen.findByRole("link", { name: "Open one" })).toBeInTheDocument();
  });

  it("new, edit, close and delete with the number of issues that lose the milestone", async () => {
    const user = userEvent.setup();
    milestones = [
      milestone({ id: "m-2027-01", title: "Ship v2", open_issues: 3, closed_issues: 2 }),
      milestone({ id: "m-2027-02", title: "Other", open_issues: 1, closed_issues: 0 }),
    ];
    renderPage();
    await screen.findByRole("heading", { level: 1, name: "Milestones" });
    await screen.findByRole("link", { name: "Ship v2" });

    await user.click(screen.getByRole("button", { name: "New milestone" }));
    const dialog = await screen.findByRole("dialog", { name: "New milestone" });
    await user.type(within(dialog).getByLabelText("Title"), "Ship v3");
    await user.type(within(dialog).getByLabelText("Description"), "Ready for launch");
    fireEvent.change(within(dialog).getByLabelText("Due date"), { target: { value: "2027-03-01" } });
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(writes().some((c) => c.method === "POST")).toBe(true));
    expect(writes().find((c) => c.method === "POST")!.body).toEqual({
      title: "Ship v3",
      description: "Ready for launch",
      due_date: "2027-03-01",
    });
    expect(await screen.findByRole("link", { name: "Ship v3" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "More actions for Ship v3" }));
    await user.click(await screen.findByRole("menuitem", { name: "Edit" }));
    const edit = await screen.findByRole("dialog", { name: "Edit milestone" });
    expect(within(edit).getByLabelText("Title")).toHaveValue("Ship v3");
    expect(within(edit).getByLabelText("Description")).toHaveValue("Ready for launch");
    expect(within(edit).getByLabelText("Due date")).toHaveValue("2027-03-01");
    await user.clear(within(edit).getByLabelText("Title"));
    await user.type(within(edit).getByLabelText("Title"), "Ship v3.1");
    fireEvent.change(within(edit).getByLabelText("Due date"), { target: { value: "" } });
    await user.click(within(edit).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(writes().filter((c) => c.method === "PATCH" && c.path.includes("/milestones/")).length).toBeGreaterThan(0),
    );
    const editCall = writes().find((c) => c.method === "PATCH" && c.path.includes("/milestones/"))!;
    expect(editCall.body).toEqual({ title: "Ship v3.1", due_date: null });
    expect(await screen.findByRole("link", { name: "Ship v3.1" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "More actions for Ship v3.1" }));
    await user.click(await screen.findByRole("menuitem", { name: "Close" }));
    await waitFor(() =>
      expect(writes().filter((c) => c.method === "PATCH").some((c) => (c.body as { closed?: boolean }).closed === true)).toBe(true),
    );
    await waitFor(() => expect(screen.queryByRole("link", { name: "Ship v3.1" })).not.toBeInTheDocument());

    await user.click(screen.getByRole("button", { name: "More actions for Ship v2" }));
    await user.click(await screen.findByRole("menuitem", { name: "Delete" }));
    const confirm = await screen.findByRole("alertdialog");
    expect(confirm).toHaveTextContent("Delete Ship v2?");
    expect(confirm).toHaveTextContent("5 issues will lose this milestone.");
    await user.click(within(confirm).getByRole("button", { name: "Delete" }));
    await waitFor(() =>
      expect(writes().some((c) => c.method === "DELETE" && c.path.endsWith("/milestones/m-2027-01"))).toBe(true),
    );
    await waitFor(() => expect(screen.queryByRole("link", { name: "Ship v2" })).not.toBeInTheDocument());
  });

  it("refuses names with a comma or a quote with a sentence and keeps the text; server errors keep the dialog", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByRole("heading", { level: 1, name: "Milestones" });
    await user.click(screen.getByRole("button", { name: "New milestone" }));
    const dialog = await screen.findByRole("dialog", { name: "New milestone" });
    const title = within(dialog).getByLabelText("Title");
    await user.type(title, "Ship, v2");
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "A milestone title cannot contain a comma or a double quote.",
    );
    expect(writes()).toHaveLength(0);
    expect(title).toHaveValue("Ship, v2");
    await user.clear(title);
    await user.type(title, 'Ship "v2"');
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "A milestone title cannot contain a comma or a double quote.",
    );
    expect(writes()).toHaveLength(0);

    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "POST" && p === "/ws/acme/dbt/plan/milestones") {
        return new ApiError(409, "A milestone with that title already exists.", "plan_milestone_exists", {
          error: "A milestone with that title already exists.",
          code: "plan_milestone_exists",
        });
      }
      return defaults(method, path, body);
    };
    await user.clear(title);
    await user.type(title, "Ship v2");
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("A milestone with that title already exists.");
    expect(title).toHaveValue("Ship v2");
    expect(screen.getByRole("dialog", { name: "New milestone" })).toBeInTheDocument();
  });

  it("edit sends only the fields that changed", async () => {
    const user = userEvent.setup();
    milestones = [
      milestone({ id: "m-2027-01", title: "Ship v2", description: "Ready for launch", due_date: "2027-01-31", open_issues: 1, closed_issues: 0 }),
    ];
    renderPage();
    await screen.findByRole("link", { name: "Ship v2" });
    await user.click(screen.getByRole("button", { name: "More actions for Ship v2" }));
    await user.click(await screen.findByRole("menuitem", { name: "Edit" }));
    const edit = await screen.findByRole("dialog", { name: "Edit milestone" });
    await user.clear(within(edit).getByLabelText("Description"));
    await user.type(within(edit).getByLabelText("Description"), "Updated notes");
    await user.click(within(edit).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(writes().filter((c) => c.method === "PATCH" && c.path.includes("/milestones/")).length).toBeGreaterThan(0),
    );
    expect(writes().find((c) => c.method === "PATCH" && c.path.includes("/milestones/"))!.body).toEqual({
      description: "Updated notes",
    });
  });

  it("a refused delete shows the error, stays open and disables Delete while pending, and closes on success", async () => {
    const user = userEvent.setup();
    milestones = [milestone({ id: "m-2027-01", title: "Ship v2", open_issues: 1, closed_issues: 0 })];
    renderPage();
    await screen.findByRole("link", { name: "Ship v2" });
    await user.click(screen.getByRole("button", { name: "More actions for Ship v2" }));
    await user.click(await screen.findByRole("menuitem", { name: "Delete" }));
    const confirm = await screen.findByRole("alertdialog");
    let fail: (error: unknown) => void = () => undefined;
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "DELETE" && p === "/ws/acme/dbt/plan/milestones/m-2027-01") {
        return new Promise((_resolve, reject) => {
          fail = reject;
        });
      }
      return defaults(method, path, body);
    };
    const action = within(confirm).getByRole("button", { name: "Delete" });
    await user.click(action);
    expect(action).toBeDisabled();
    fail(new ApiError(409, "This milestone is used by a saved filter.", "plan_milestone_in_use", { error: "This milestone is used by a saved filter.", code: "plan_milestone_in_use" }));
    expect(await within(confirm).findByRole("alert")).toHaveTextContent("This milestone is used by a saved filter.");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(within(confirm).getByRole("button", { name: "Delete" })).not.toBeDisabled();
    h.reply = (method, path, body) => defaults(method, path, body);
    await user.click(within(confirm).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await waitFor(() => expect(screen.queryByRole("link", { name: "Ship v2" })).not.toBeInTheDocument());
  });

  it("read only, no permission, 501 and 503 as on the list", async () => {
    const user = userEvent.setup();
    h.perms = new Set(["dbt:read", "dbt:plan:read"]);
    const readOnly = renderPage();
    await screen.findByRole("heading", { level: 1, name: "Milestones" });
    expect(await screen.findByRole("link", { name: "2027-01" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "New milestone" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^More actions/ })).not.toBeInTheDocument();
    expect(writes()).toHaveLength(0);
    readOnly.unmount();

    h.perms = new Set(["dbt:read"]);
    const forbidden = renderPage();
    expect(
      await screen.findByText("You need the dbt:plan:read permission to read issues in this workspace."),
    ).toBeInTheDocument();
    forbidden.unmount();

    h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
    h.calls = [];
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "GET" && p === "/ws/acme/dbt/plan/milestones") {
        return new ApiError(501, "not implemented", "not_implemented", { error: "not implemented", code: "not_implemented" });
      }
      return defaults(method, path, body);
    };
    const unavailable = renderPage();
    expect(await screen.findByRole("heading", { name: "Milestones aren't available yet" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Open Pipelines" })).toHaveAttribute("href", "/pipelines/acme");
    unavailable.unmount();

    let fail = true;
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "GET" && p === "/ws/acme/dbt/plan/milestones" && fail) {
        return new ApiError(503, "The milestones are restarting.", "unavailable", {
          error: "The milestones are restarting.",
          code: "unavailable",
        });
      }
      return defaults(method, path, body);
    };
    renderPage();
    expect(await screen.findByRole("alert")).toHaveTextContent("The milestones are restarting.");
    fail = false;
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("link", { name: "2027-01" })).toBeInTheDocument();
  });
});
