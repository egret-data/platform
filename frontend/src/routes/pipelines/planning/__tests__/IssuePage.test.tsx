import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider, useQueryClient } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type {
  DbtPlanningBoard,
  DbtPlanningIssueDetail,
  DbtPlanningLabel,
  DbtPlanningMilestone,
  DbtPlanningPerson,
  DbtPlanningUpdateIssue,
} from "@/api/generated/model";
import IssuePage from "../IssuePage";
import {
  BOARD,
  ISSUES,
  LABELS,
  MILESTONES,
  PERSON,
  PR_50,
  ago,
  issueDetail,
  issuePage,
  milestoneList,
  milestoneRef,
  subIssues,
} from "./planData";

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

vi.mock("@/api/client", async (orig) => {
  const mod = await orig<typeof import("@/api/client")>();
  const { jsonFetch } = await import("@/test/jsonFetch");
  const apiFetch = jsonFetch(async (path: string, init?: RequestInit) => {
    const method = (init?.method ?? "GET").toUpperCase();
    const raw = init?.body;
    const body = typeof raw === "string" ? JSON.parse(raw) : undefined;
    h.calls.push({ method, path, body });
    const r = h.reply(method, path, body);
    if (r instanceof Error) throw r;
    return (await r) as unknown;
  });
  return {
    ...mod,
    apiFetch,
    apiJson: async (path: string, init?: RequestInit) => (await apiFetch(path, init)).json(),
  };
});

let current: DbtPlanningIssueDetail;
let labelsData: DbtPlanningLabel[];
let milestonesData: DbtPlanningMilestone[];
let peopleData: DbtPlanningPerson[];
let boardData: DbtPlanningBoard;

function parentOf(n: number) {
  const found = ISSUES.find((i) => i.number === n);
  if (!found) throw new Error(`no fixture issue ${n}`);
  return {
    number: found.number,
    key: found.key,
    title: found.title,
    state: found.state,
    close_reason: found.close_reason,
    status: found.status,
    sub_issues: found.sub_issues,
  };
}

function resetServer(over: Partial<DbtPlanningIssueDetail> = {}) {
  current = issueDetail({
    number: 3,
    key: "EG-3",
    title: "Book refunds on the day of the order",
    description: "Refunds are booked on the day they are paid. See EG-9 and #9.",
    text_version: 5,
    type: "feature",
    status: "in_progress",
    state: "open",
    close_reason: null,
    parent: parentOf(1),
    sub_issues: subIssues(3, 1),
    assignees: [PERSON.lan, PERSON.minh],
    labels: LABELS.filter((l) => ["finance", "dbt"].includes(l.name)),
    milestone: milestoneRef(MILESTONES[0]!),
    author: PERSON.minh,
    pull_requests: [PR_50],
    pull_requests_count: 1,
    comments_count: 1,
    created_at: ago(3),
    updated_at: ago(2),
    children: ISSUES.filter((i) => [8, 9].includes(i.number)),
    viewer: { can_edit: true, can_delete: true, can_link: true, can_create_branch: false },
    ...over,
  });
  labelsData = LABELS.map((l) => ({ ...l }));
  milestonesData = MILESTONES.map((m) => ({ ...m }));
  peopleData = [PERSON.lan, PERSON.minh, PERSON.ha];
  boardData = BOARD;
}

function applyPatch(body: DbtPlanningUpdateIssue): DbtPlanningIssueDetail {
  if (body.title !== undefined) current = { ...current, title: body.title ?? "" };
  if (body.description !== undefined) current = { ...current, description: body.description ?? "" };
  if (body.title !== undefined || body.description !== undefined) {
    current = { ...current, text_version: (current.text_version ?? 0) + 1 };
  }
  if (body.type !== undefined) current = { ...current, type: body.type };
  if (body.status !== undefined) {
    current = {
      ...current,
      status: body.status ?? current.status,
      state: body.status === "done" ? "closed" : "open",
      close_reason: body.status === "done" ? "completed" : null,
      closed_at: body.status === "done" ? ago(0) : null,
    };
  }
  if (body.parent !== undefined) {
    current = { ...current, parent: body.parent === null ? null : parentOf(body.parent) };
  }
  if (body.milestone !== undefined) {
    const found = body.milestone === null ? null : milestonesData.find((m) => m.id === body.milestone) ?? null;
    current = { ...current, milestone: found ? milestoneRef(found) : null };
  }
  if (body.assignees !== undefined) {
    current = { ...current, assignees: peopleData.filter((p) => (body.assignees ?? []).includes(p.id)) };
  }
  if (body.labels !== undefined) {
    current = { ...current, labels: labelsData.filter((l) => (body.labels ?? []).includes(l.id)) };
  }
  current = { ...current, updated_at: new Date().toISOString() };
  return current;
}

function defaults(method: string, path: string, body: unknown): unknown {
  const url = new URL(path, "http://x");
  const p = url.pathname;
  if (method === "GET" && p === "/auth/me") {
    return { user_id: PERSON.lan.id, email: "lan@example.com", platform_roles: [], permissions: [] };
  }
  if (method === "GET" && p === "/ws/acme/dbt/plan/issues") return issuePage(ISSUES, 6, 2);
  const one = /^\/ws\/acme\/dbt\/plan\/issues\/(\d+)$/.exec(p);
  if (one) {
    const n = Number(one[1]);
    if (method === "GET") {
      if (current.number !== n) return new ApiError(404, "No such issue", "not_found");
      return current;
    }
    if (method === "PATCH") return applyPatch((body ?? {}) as DbtPlanningUpdateIssue);
  }
  if (method === "GET" && p === "/ws/acme/dbt/plan/labels") return { items: labelsData };
  if (method === "POST" && p === "/ws/acme/dbt/plan/labels") {
    const input = (body ?? {}) as { name: string };
    const created: DbtPlanningLabel = { id: `label-${input.name}`, name: input.name, color: "gray" };
    labelsData = [...labelsData, created];
    return created;
  }
  if (method === "GET" && p === "/ws/acme/dbt/plan/milestones") {
    return milestoneList(milestonesData, milestonesData.length, 0);
  }
  if (method === "GET" && p === "/ws/acme/dbt/plan/people") return { people: peopleData };
  if (method === "GET" && p === "/ws/acme/dbt/plan/board") return boardData;
  return new ApiError(404, "not found", "not_found");
}

function LocationProbe() {
  const loc = useLocation();
  return <output data-testid="loc">{`${loc.pathname}${loc.search}`}</output>;
}

function RefetchProbe() {
  const qc = useQueryClient();
  return (
    <button type="button" onClick={() => void qc.invalidateQueries({ queryKey: ["planning", "acme"] })}>
      Refetch
    </button>
  );
}

function renderPage(entry = "/pipelines/acme/issues/EG-3", probe = false) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[entry]}>
        <Routes>
          <Route
            path="/pipelines/:workspace/issues/:key"
            element={
              <>
                <IssuePage />
                <LocationProbe />
                {probe ? <RefetchProbe /> : null}
              </>
            }
          />
          <Route path="/pipelines/:workspace/issues" element={<p>Issues list</p>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const patchCalls = () => h.calls.filter((c) => c.method === "PATCH");
const issueGets = () => h.calls.filter((c) => c.method === "GET" && /\/dbt\/plan\/issues(\/|$)/.test(c.path.split("?")[0]!));

beforeEach(() => {
  sessionStorage.clear();
  h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
  h.calls = [];
  resetServer();
  h.reply = (method, path, body) => defaults(method, path, body);
});

describe("Issue page head", () => {
  it("shows title, key, state, parent chip, single pull request chip, ring and Edit, and edits the title", async () => {
    const user = userEvent.setup();
    renderPage();
    const heading = await screen.findByRole("heading", { level: 1 });
    expect(heading).toHaveTextContent("Book refunds on the day of the order");
    expect(heading).toHaveTextContent("EG-3");
    expect(screen.getByText("Open")).toBeInTheDocument();
    expect(screen.getAllByText("minh").length).toBeGreaterThan(0);
    expect(screen.getByText(/opened 3 days ago/)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Parent: Revenue figures Finance can trust/ })).toHaveAttribute(
      "href",
      "/pipelines/acme/issues/EG-1",
    );
    expect(screen.getByRole("link", { name: "#50" })).toHaveAttribute("href", "/pipelines/acme/changes/p1/50");
    const header = document.querySelector("header")!;
    expect(within(header).getByTitle("Sub-issues")).toHaveTextContent("1 / 3");
    expect(screen.getByRole("button", { name: "New issue" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Edit" }));
    const input = screen.getByLabelText("Title");
    expect(input).toHaveValue("Book refunds on the day of the order");
    await user.clear(input);
    await user.type(input, "Book refunds the same day");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toMatchObject({ title: "Book refunds the same day", text_version: 5 });
    expect(await screen.findByRole("heading", { level: 1 })).toHaveTextContent("Book refunds the same day");

    // Cancel leaves the title alone and sends nothing.
    await user.click(screen.getByRole("button", { name: "Edit" }));
    await user.clear(screen.getByLabelText("Title"));
    await user.type(screen.getByLabelText("Title"), "Do not save");
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Book refunds the same day");
    expect(patchCalls()).toHaveLength(1);

    // Escape cancels too.
    await user.click(screen.getByRole("button", { name: "Edit" }));
    await user.type(screen.getByLabelText("Title"), "x");
    await user.keyboard("{Escape}");
    expect(screen.queryByLabelText("Title")).not.toBeInTheDocument();
    expect(patchCalls()).toHaveLength(1);
  });

  it("does not save a title Enter that ends an IME composition", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: "Edit" }));
    const input = screen.getByLabelText("Title");
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    expect(patchCalls()).toHaveLength(0);
    expect(screen.getByLabelText("Title")).toBeInTheDocument();
  });

  it.each([
    ["open", "open", null, "Open", "bg-issue-open", "text-issue-open-foreground"],
    ["closed", "closed", "completed", "Closed", "bg-issue-closed", "text-issue-closed-foreground"],
    ["closed", "closed", "not_planned", "Closed as not planned", "bg-issue-neutral", "text-issue-neutral-foreground"],
    ["closed", "closed", "duplicate", "Closed as duplicate", "bg-issue-neutral", "text-issue-neutral-foreground"],
  ] as const)("state badge for %s / %s", async (_label, state, closeReason, text, bgClass, inkClass) => {
    resetServer({ state, status: state === "closed" ? "done" : "in_progress", close_reason: closeReason });
    renderPage();
    expect(await screen.findByText(text)).toBeInTheDocument();
    const badge = document.querySelector('[data-name="state"]') as HTMLElement;
    expect(badge.className).toContain("rounded-full");
    expect(badge.className).toContain(bgClass);
    expect(badge.className).toContain(inkClass);
  });
});

describe("Description box", () => {
  it("shows Markdown with EG-9 linked and #9 as text; failed save keeps the text; cancel leaves it", async () => {
    const user = userEvent.setup();
    renderPage();
    const eg9 = await screen.findByRole("link", { name: "EG-9" });
    expect(eg9).toHaveAttribute("href", "/pipelines/acme/issues/EG-9");
    expect(screen.queryByRole("link", { name: "#9" })).not.toBeInTheDocument();
    expect(screen.getByText(/Refunds are booked/)).toBeInTheDocument();
    expect(screen.getAllByText("minh").length).toBeGreaterThan(0);
    expect(screen.getByText(/opened 3 days ago/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Edit description" }));
    const area = screen.getByLabelText("Description");
    expect(area).toHaveValue("Refunds are booked on the day they are paid. See EG-9 and #9.");

    h.reply = (method, path, body) => {
      if (method === "PATCH" && path.endsWith("/dbt/plan/issues/3")) {
        return new ApiError(422, "The description is too long.", "plan_text_too_long", {
          error: "The description is too long.",
          code: "plan_text_too_long",
          details: { field: "description", max: 20000 },
        });
      }
      return defaults(method, path, body);
    };
    await user.clear(area);
    await user.type(area, "Keep this text");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The description is too long.");
    expect(screen.getByLabelText("Description")).toHaveValue("Keep this text");

    h.reply = (method, path, body) => defaults(method, path, body);
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByLabelText("Description")).not.toBeInTheDocument());
    expect(await screen.findByText("Keep this text")).toBeInTheDocument();
    expect(patchCalls().at(-1)!.body).toMatchObject({ description: "Keep this text", text_version: 5 });

    await user.click(screen.getByRole("button", { name: "Edit description" }));
    await user.type(screen.getByLabelText("Description"), " more");
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByText("Keep this text")).toBeInTheDocument();
    expect(patchCalls()).toHaveLength(2);
  });

  it("conflict keeps both texts: Keep mine resends the current version and a second 409 works", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByText(/Refunds are booked/);
    await user.click(screen.getByRole("button", { name: "Edit description" }));
    await user.clear(screen.getByLabelText("Description"));
    await user.type(screen.getByLabelText("Description"), "My text");

    let conflictVersion = 2;
    let conflictTheirs = "Their text";
    h.reply = (method, path, body) => {
      if (method === "PATCH" && path.endsWith("/dbt/plan/issues/3")) {
        const incoming = body as DbtPlanningUpdateIssue;
        if (incoming.text_version !== conflictVersion) {
          return new ApiError(409, "The issue changed.", "plan_issue_stale", {
            error: "The issue changed.",
            code: "plan_issue_stale",
            details: { current: { title: current.title, description: conflictTheirs, version: conflictVersion } },
          });
        }
        if (conflictVersion === 2) {
          conflictVersion = 3;
          conflictTheirs = "Newest text";
          return new ApiError(409, "The issue changed.", "plan_issue_stale", {
            error: "The issue changed.",
            code: "plan_issue_stale",
            details: { current: { title: current.title, description: conflictTheirs, version: conflictVersion } },
          });
        }
        return applyPatch(incoming);
      }
      return defaults(method, path, body);
    };

    await user.click(screen.getByRole("button", { name: "Save" }));
    const region = await screen.findByRole("region", { name: "Text conflict" });
    expect(within(region).getByText("My text")).toBeInTheDocument();
    expect(within(region).getByText("Their text")).toBeInTheDocument();
    expect(within(region).getByRole("button", { name: "Keep mine" })).toBeInTheDocument();
    expect(within(region).getByRole("button", { name: "Use theirs" })).toBeInTheDocument();
    expect(within(region).getByRole("button", { name: "Edit" })).toBeInTheDocument();

    // Keep mine sends the server's current version.
    await user.click(within(region).getByRole("button", { name: "Keep mine" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(2));
    expect(patchCalls()[1]!.body).toMatchObject({ description: "My text", text_version: 2 });
    const second = await screen.findByRole("region", { name: "Text conflict" });
    expect(within(second).getByText("Newest text")).toBeInTheDocument();

    await user.click(within(second).getByRole("button", { name: "Keep mine" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(3));
    expect(patchCalls()[2]!.body).toMatchObject({ description: "My text", text_version: 3 });
    expect(await screen.findByText("My text")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Text conflict" })).not.toBeInTheDocument();
  });

  it("conflict Use theirs and Edit", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByText(/Refunds are booked/);
    await user.click(screen.getByRole("button", { name: "Edit description" }));
    await user.clear(screen.getByLabelText("Description"));
    await user.type(screen.getByLabelText("Description"), "My text");
    h.reply = (method, path, body) => {
      if (method === "PATCH" && path.endsWith("/dbt/plan/issues/3")) {
        return new ApiError(409, "The issue changed.", "plan_issue_stale", {
          error: "The issue changed.",
          code: "plan_issue_stale",
          details: { current: { title: current.title, description: "Their text", version: 2 } },
        });
      }
      return defaults(method, path, body);
    };
    await user.click(screen.getByRole("button", { name: "Save" }));
    const region = await screen.findByRole("region", { name: "Text conflict" });
    await user.click(within(region).getByRole("button", { name: "Use theirs" }));
    expect(await screen.findByText("Their text")).toBeInTheDocument();
    expect(screen.queryByLabelText("Description")).not.toBeInTheDocument();
    expect(patchCalls()).toHaveLength(1);

    // Edit returns to the editor with mine and adopts the current version.
    await user.click(screen.getByRole("button", { name: "Edit description" }));
    await user.clear(screen.getByLabelText("Description"));
    await user.type(screen.getByLabelText("Description"), "Mine again");
    await user.click(screen.getByRole("button", { name: "Save" }));
    const region2 = await screen.findByRole("region", { name: "Text conflict" });
    await user.click(within(region2).getByRole("button", { name: "Edit" }));
    expect(screen.getByLabelText("Description")).toHaveValue("Mine again");
    h.reply = (method, path, body) => defaults(method, path, body);
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(3));
    expect(patchCalls()[2]!.body).toMatchObject({ description: "Mine again", text_version: 2 });
  });

  it("typed text survives a refetch, persists as a per-workspace/issue draft, and reload warns", async () => {
    const user = userEvent.setup();
    const first = renderPage(undefined, true);
    await screen.findByText(/Refunds are booked/);
    await user.click(screen.getByRole("button", { name: "Edit description" }));
    const area = screen.getByLabelText("Description");
    await user.clear(area);
    await user.type(area, "Typing while refetching");

    expect(Object.keys(sessionStorage).some((k) => k.includes("acme") && k.includes("3"))).toBe(true);

    const beforeunload = new Event("beforeunload", { cancelable: true });
    fireEvent(window, beforeunload);
    expect(beforeunload.defaultPrevented).toBe(true);

    // A refetch while typing does not reset the editor.
    await user.click(screen.getByRole("button", { name: "Refetch" }));
    await waitFor(() => expect(issueGets().length).toBeGreaterThan(1));
    expect(screen.getByLabelText("Description")).toHaveValue("Typing while refetching");

    // Leaving and coming back offers the sessionStorage draft.
    await user.click(screen.getByRole("link", { name: "Issues" }));
    expect(await screen.findByText("Issues list")).toBeInTheDocument();
    first.unmount();
    renderPage("/pipelines/acme/issues/EG-3");
    expect(await screen.findByText(/unsaved description draft/i)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Resume draft" }));
    expect(screen.getByLabelText("Description")).toHaveValue("Typing while refetching");
  });
});

describe("Issue side column", () => {
  it("sets and clears assignees, labels, type and milestone, and creates a label typed", async () => {
    const user = userEvent.setup();
    resetServer({ assignees: [], labels: [], milestone: null, type: null });
    renderPage();
    await screen.findByRole("heading", { level: 1 });

    // Assign yourself when empty.
    await user.click(screen.getByRole("button", { name: "Assign yourself" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toMatchObject({ assignees: [PERSON.lan.id] });
    expect(screen.getAllByText("lan").length).toBeGreaterThan(0);

    // Edit assignees menu adds a person.
    await user.click(screen.getByRole("button", { name: "Edit assignees" }));
    const ha = await screen.findByRole("menuitemcheckbox", { name: "ha" });
    expect(ha).toHaveAttribute("aria-checked", "false");
    await user.click(ha);
    await waitFor(() => expect(patchCalls()).toHaveLength(2));
    expect(patchCalls()[1]!.body).toMatchObject({ assignees: [PERSON.lan.id, PERSON.ha.id] });

    // Labels: set and clear.
    await user.click(screen.getByRole("button", { name: "Edit labels" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "airflow" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(3));
    expect(patchCalls()[2]!.body).toMatchObject({ labels: ["label-airflow"] });
    expect(screen.getByText("airflow")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Edit labels" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "airflow" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(4));
    expect(patchCalls()[3]!.body).toMatchObject({ labels: [] });
    expect(screen.queryByText("airflow")).not.toBeInTheDocument();

    // Unknown label typed is created and applied.
    await user.click(screen.getByRole("button", { name: "Edit labels" }));
    await user.type(await screen.findByLabelText("Find or create a label"), "new-label");
    await user.click(screen.getByRole("menuitem", { name: 'Create label "new-label"' }));
    await waitFor(() => expect(h.calls.some((c) => c.method === "POST" && c.path.endsWith("/dbt/plan/labels"))).toBe(true));
    await waitFor(() => expect(patchCalls()).toHaveLength(5));
    expect(patchCalls()[4]!.body).toMatchObject({ labels: ["label-new-label"] });
    expect(screen.getByText("new-label")).toBeInTheDocument();

    // Type: set and clear.
    await user.click(screen.getByRole("button", { name: "Edit type" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "Bug" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(6));
    expect(patchCalls()[5]!.body).toMatchObject({ type: "bug" });
    expect(screen.getByText("Bug")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Edit type" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "Bug" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(7));
    expect(patchCalls()[6]!.body).toMatchObject({ type: null });
    expect(screen.getByText("No type")).toBeInTheDocument();

    // Milestone: set and clear.
    await user.click(screen.getByRole("button", { name: "Edit milestone" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "2027-02" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(8));
    expect(patchCalls()[7]!.body).toMatchObject({ milestone: "m-2027-02" });
    const mileLink = screen.getByRole("link", { name: "2027-02" });
    expect(mileLink).toHaveAttribute("href", "/pipelines/acme/issues?q=is%3Aopen%20milestone%3A2027-02");
    await user.click(screen.getByRole("button", { name: "Edit milestone" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "2027-02" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(9));
    expect(patchCalls()[8]!.body).toMatchObject({ milestone: null });
    expect(screen.getByText("No milestone")).toBeInTheDocument();
  });

  it("assignees cap at 10 and an error returns the old value with the server's message", async () => {
    const user = userEvent.setup();
    const manyPeople: DbtPlanningPerson[] = Array.from({ length: 11 }, (_, i) => ({
      id: `00000000-0000-0000-0000-0000000002${String(i).padStart(2, "0")}`,
      display_name: `person ${i + 1}`,
      hint: null,
    }));
    resetServer({ assignees: manyPeople.slice(0, 10) });
    h.reply = (method, path, body) => {
      const url = new URL(path, "http://x");
      if (method === "GET" && url.pathname === "/ws/acme/dbt/plan/people") {
        return { people: manyPeople };
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: "Edit assignees" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "person 11" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/at most 10/i);
    expect(patchCalls()).toHaveLength(0);

    // An error on a label change keeps the old label and shows the message.
    h.reply = (method, path, body) => {
      if (method === "PATCH" && path.endsWith("/dbt/plan/issues/3")) {
        return new ApiError(422, "The label does not exist.", "plan_label_not_found", {
          error: "The label does not exist.",
          code: "plan_label_not_found",
        });
      }
      return defaults(method, path, body);
    };
    await user.keyboard("{Escape}");
    await user.click(screen.getByRole("button", { name: "Edit labels" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "urgent" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The label does not exist.");
    expect(screen.getByText("finance")).toBeInTheDocument();
    expect(screen.queryByText("urgent")).not.toBeInTheDocument();
  });

  it("status in Projects: Done closes even with open sub-issues, leaving Done reopens, and the badge follows", async () => {
    const user = userEvent.setup();
    resetServer({ status: "todo", state: "open", close_reason: null, sub_issues: subIssues(3, 1) });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    expect(await screen.findByText("Open")).toBeInTheDocument();
    expect(await screen.findByRole("link", { name: "Data platform" })).toHaveAttribute(
      "href",
      "/pipelines/acme/board",
    );
    const status = screen.getByRole("button", { name: /Todo/ });
    expect(status).toBeInTheDocument();
    expect(status.querySelector("svg")?.getAttribute("fill")).toBe("none");

    await user.click(status);
    const done = await screen.findByRole("menuitemradio", { name: "Done" });
    expect(done.querySelector("svg")?.getAttribute("fill")).toBe("none");
    await user.click(done);
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toMatchObject({ status: "done" });
    expect(await screen.findByText("Closed")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /Done/ }));
    await user.click(await screen.findByRole("menuitemradio", { name: "In progress" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(2));
    expect(patchCalls()[1]!.body).toMatchObject({ status: "in_progress" });
    expect(await screen.findByText("Open")).toBeInTheDocument();
  });

  it("relationships set, replace and remove the parent, leaving out itself and its children", async () => {
    const user = userEvent.setup();
    resetServer({ parent: null });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const rel = () => within(document.querySelector('[data-name="Relationships"]') as HTMLElement);
    expect(screen.getByText("None yet")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Edit parent" }));
    expect(await screen.findByRole("menuitemcheckbox", { name: /Revenue figures Finance can trust/ })).toBeInTheDocument();
    expect(screen.queryByRole("menuitemcheckbox", { name: /Book refunds on the day of the order/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("menuitemcheckbox", { name: /Agree on the rule with Finance/ })).not.toBeInTheDocument();
    await user.click(screen.getByRole("menuitemcheckbox", { name: /Revenue figures Finance can trust/ }));
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toMatchObject({ parent: 1 });
    expect(await rel().findByRole("link", { name: /Revenue figures Finance can trust/ })).toHaveAttribute(
      "href",
      "/pipelines/acme/issues/EG-1",
    );

    await user.click(screen.getByRole("button", { name: "Edit parent" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: /Load exchange rates every day/ }));
    await waitFor(() => expect(patchCalls()).toHaveLength(2));
    expect(patchCalls()[1]!.body).toMatchObject({ parent: 4 });
    expect(await rel().findByRole("link", { name: /Load exchange rates every day/ })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Edit parent" }));
    await user.click(await screen.findByRole("menuitem", { name: "Remove parent" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(3));
    expect(patchCalls()[2]!.body).toMatchObject({ parent: null });
    expect(await screen.findByText("None yet")).toBeInTheDocument();

    // A cycle refused by the server is shown in words and keeps the old parent.
    await user.click(screen.getByRole("button", { name: "Edit parent" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: /Revenue figures Finance can trust/ }));
    await waitFor(() => expect(patchCalls()).toHaveLength(4));
    h.reply = (method, path, body) => {
      if (method === "PATCH" && path.endsWith("/dbt/plan/issues/3")) {
        return new ApiError(409, "That would make a cycle.", "plan_parent_cycle", {
          error: "That would make a cycle.",
          code: "plan_parent_cycle",
        });
      }
      return defaults(method, path, body);
    };
    await user.click(screen.getByRole("button", { name: "Edit parent" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: /Load exchange rates every day/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/cycle/i);
    expect(rel().getByRole("link", { name: /Revenue figures Finance can trust/ })).toBeInTheDocument();
  });

  it("deleted people, labels and milestones have plain words", async () => {
    resetServer({
      author: null,
      assignees: [{ id: "gone-1", display_name: "", hint: null }],
      labels: [{ id: "gone-label", name: "", color: "gray" }],
      milestone: { id: "gone-m", title: "", due_date: null },
    });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    expect(screen.getAllByText("Deleted user").length).toBeGreaterThan(0);
    expect(screen.getByText("Deleted label")).toBeInTheDocument();
    expect(screen.getByText("Deleted milestone")).toBeInTheDocument();
  });
});

describe("Issue page states and keys", () => {
  it("read-only has no controls", async () => {
    h.perms = new Set(["dbt:read", "dbt:plan:read"]);
    resetServer({ viewer: { can_edit: false, can_delete: false, can_link: false, can_create_branch: false } });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    for (const name of [
      "Edit",
      "New issue",
      "Edit description",
      "Edit assignees",
      "Edit labels",
      "Edit type",
      "Edit milestone",
      "Edit parent",
      "Assign yourself",
    ]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
    expect(screen.queryByRole("button", { name: /Todo/ })).not.toBeInTheDocument();
  });

  it.each(["EG-x", "9", "#9", "EG-09"])("bad key %s is not found without a request", async (key) => {
    renderPage(`/pipelines/acme/issues/${encodeURIComponent(key)}`);
    expect(await screen.findByRole("heading", { name: "Issue not found" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Issues/i })).toHaveAttribute("href", "/pipelines/acme/issues");
    expect(issueGets()).toHaveLength(0);
  });

  it("deleted or unknown issue is not found with a link", async () => {
    h.reply = (method, path, body) => {
      if (method === "GET" && /\/dbt\/plan\/issues\/\d+$/.test(path)) {
        return new ApiError(404, "No such issue", "not_found");
      }
      return defaults(method, path, body);
    };
    renderPage("/pipelines/acme/issues/EG-99");
    expect(await screen.findByRole("heading", { name: "Issue not found" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Issues/i })).toHaveAttribute("href", "/pipelines/acme/issues");
  });

  it("eg-9 opens EG-9", async () => {
    current = issueDetail({
      number: 9,
      key: "EG-9",
      title: "Change fct_revenue",
      description: "",
      text_version: 1,
      children: [],
    });
    renderPage("/pipelines/acme/issues/eg-9");
    const heading = await screen.findByRole("heading", { level: 1 });
    expect(heading).toHaveTextContent("Change fct_revenue");
    expect(heading).toHaveTextContent("EG-9");
    expect(h.calls.some((c) => c.method === "GET" && c.path.endsWith("/dbt/plan/issues/9"))).toBe(true);
  });

  it("loading shows a skeleton and an error shows the server's message with Retry", async () => {
    let fail: unknown = new ApiError(400, "The issue could not be read.", "invalid_input");
    h.reply = (method, path, body) => {
      if (method === "GET" && /\/dbt\/plan\/issues\/3$/.test(path)) {
        if (fail) return Promise.reject(fail);
      }
      return defaults(method, path, body);
    };
    renderPage();
    expect(await screen.findByTestId("issue-skeleton")).toBeInTheDocument();
    expect(await screen.findByRole("alert")).toHaveTextContent("The issue could not be read.");
    fail = null;
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("heading", { level: 1 })).toHaveTextContent("Book refunds on the day of the order");
  });
});
