import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider, useQueryClient } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { announceSignOut } from "@/components/sheets/collab/signOutSync";
import { ApiError } from "@/api/client";
import type {
  DbtPlanningBoard,
  DbtPlanningIssueDetail,
  DbtPlanningLabel,
  DbtPlanningMilestone,
  DbtPlanningPerson,
  DbtPlanningTimelineEntry,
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
  changeRequest,
  issueDetail,
  issuePage,
  milestoneList,
  milestoneRef,
  projectDto,
  pullRef,
  subIssues,
  timelineEntry,
  timelinePage,
} from "./planData";

const TIMELINE_FIXTURE = JSON.parse(
  readFileSync(resolve(__dirname, "../../../../../../crates/egret-dbt/tests/fixtures/plan_timeline.json"), "utf8"),
) as DbtPlanningTimelineEntry[];

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  calls: [] as { method: string; path: string; body: unknown }[],
  reads: [] as string[],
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
  const answer = async (path: string, init?: RequestInit) => {
    const method = (init?.method ?? "GET").toUpperCase();
    const raw = init?.body;
    const body = typeof raw === "string" ? JSON.parse(raw) : undefined;
    // Opening an issue marks it as read; those calls are kept apart from the writes the tests count.
    if (method === "POST" && path.endsWith("/read")) {
      h.reads.push(path);
      return undefined as unknown;
    }
    h.calls.push({ method, path, body });
    const r = h.reply(method, path, body);
    if (r instanceof Error) throw r;
    return (await r) as unknown;
  };
  // A test that needs a status other than 200 answers with a whole Response.
  const apiFetch = (async (path: string, init?: RequestInit) => {
    const reply = await answer(path, init);
    return reply instanceof Response ? reply : jsonFetch(() => reply)(path, init);
  }) as ReturnType<typeof jsonFetch>;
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
let projectsData: ReturnType<typeof projectDto>[];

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
    viewer: { can_edit: true, can_delete: true, can_link: true, can_create_branch: false, branch_projects: null, branch_name: null },
    ...over,
  });
  labelsData = LABELS.map((l) => ({ ...l }));
  milestonesData = MILESTONES.map((m) => ({ ...m }));
  peopleData = [PERSON.lan, PERSON.minh, PERSON.ha];
  boardData = BOARD;
  projectsData = [projectDto({ id: "p1", name: "Core data" }), projectDto({ id: "p2", name: "Ops" })];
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
      close_reason: body.status === "done" ? (body.close_reason ?? "completed") : null,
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
  if (method === "GET" && /^\/ws\/acme\/dbt\/plan\/issues\/\d+\/timeline$/.test(p)) return timelinePage([]);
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
  if (method === "GET" && p === "/ws/acme/dbt/projects") return projectsData;
  if (method === "GET" && p === "/ws/acme/dbt/projects/p1/change-requests") {
    return { items: [changeRequest({ id: "cr-50", number: 50, title: "Book refunds on the order day" })], next_cursor: null };
  }
  if (method === "GET" && p === "/ws/acme/dbt/projects/p2/change-requests") {
    return { items: [changeRequest({ id: "cr-60", number: 60, title: "Repair the nightly load" })], next_cursor: null };
  }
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
  h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write", "dbt:cr:read"]);
  h.calls = [];
  h.reads = [];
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
    const header = document.querySelector("header")!;
    expect(within(header).getByRole("link", { name: "#50" })).toHaveAttribute("href", "/pipelines/acme/changes/p1/50");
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

  it("Resume title draft keeps the version it started on: a colleague's newer title shows the conflict view", async () => {
    const user = userEvent.setup();
    const first = renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: "Edit" }));
    await user.clear(screen.getByLabelText("Title"));
    await user.type(screen.getByLabelText("Title"), "My title");
    first.unmount();

    resetServer({ title: "Their title", text_version: 6 });
    renderPage();
    expect(await screen.findByText(/unsaved title draft/i)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Resume title draft" }));
    const region = await screen.findByRole("region", { name: "Text conflict" });
    expect(within(region).getByText("My title")).toBeInTheDocument();
    expect(within(region).getByText("Their title")).toBeInTheDocument();
    await user.click(within(region).getByRole("button", { name: "Keep mine" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toMatchObject({ title: "My title", text_version: 6 });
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
  it("text typed while the description is being saved is kept in the editor, with the saved version", async () => {
    const user = userEvent.setup();
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    h.reply = async (method, path, body) => {
      if (method === "PATCH" && path.endsWith("/dbt/plan/issues/3")) {
        await gate;
        return applyPatch((body ?? {}) as DbtPlanningUpdateIssue);
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByText(/Refunds are booked/);
    await user.click(screen.getByRole("button", { name: "Edit description" }));
    await user.clear(screen.getByLabelText("Description"));
    await user.type(screen.getByLabelText("Description"), "First");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    await user.type(screen.getByLabelText("Description"), " more");
    expect(screen.getByLabelText("Description")).toHaveValue("First more");
    release();
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    expect(screen.getByLabelText("Description")).toHaveValue("First more");
    const key = Object.keys(sessionStorage).find((k) => k.endsWith(":acme:3:description"));
    expect(key).toBeDefined();
    expect(JSON.parse(sessionStorage.getItem(key!)!)).toEqual({ text: "First more", version: 6 });
  });

  it("Resume draft keeps the version it started on: a colleague's newer description shows the conflict view", async () => {
    const user = userEvent.setup();
    const first = renderPage();
    await screen.findByText(/Refunds are booked/);
    await user.click(screen.getByRole("button", { name: "Edit description" }));
    await user.clear(screen.getByLabelText("Description"));
    await user.type(screen.getByLabelText("Description"), "My draft");
    first.unmount();

    resetServer({ description: "Their newer text", text_version: 6 });
    renderPage();
    expect(await screen.findByText(/unsaved description draft/i)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Resume draft" }));
    const region = await screen.findByRole("region", { name: "Text conflict" });
    expect(within(region).getByText("My draft")).toBeInTheDocument();
    expect(within(region).getByText("Their newer text")).toBeInTheDocument();
    await user.click(within(region).getByRole("button", { name: "Use theirs" }));
    expect(await screen.findByText("Their newer text")).toBeInTheDocument();
    expect(patchCalls()).toHaveLength(0);
  });

  it("a hostile description shows as plain text with one sentence and Edit still opens the editor", async () => {
    const user = userEvent.setup();
    const hostile = "- ".repeat(2000) + "a";
    resetServer({ description: hostile });
    renderPage();
    expect(await screen.findByText(/nested too deeply/)).toBeInTheDocument();
    expect(document.querySelector('[data-name="Description"] pre')?.textContent).toBe(hostile);
    await user.click(screen.getByRole("button", { name: "Edit description" }));
    expect(screen.getByLabelText("Description")).toHaveValue(hostile);
  });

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

  it("assignees picker searches people through the API, so the 11th person can be found", async () => {
    const user = userEvent.setup();
    resetServer({ assignees: [] });
    const firstTen = Array.from({ length: 10 }, (_, i) => ({
      id: `00000000-0000-0000-0000-0000000000${String(i + 10)}`,
      display_name: `person ${i + 1}`,
      hint: null,
    }));
    const eleventh = { id: "00000000-0000-0000-0000-000000000099", display_name: "eleven", hint: null };
    peopleData = [...firstTen, eleventh];
    h.reply = (method, path, body) => {
      const url = new URL(path, "http://x");
      if (method === "GET" && url.pathname === "/ws/acme/dbt/plan/people") {
        const q = url.searchParams.get("q") ?? "";
        return { people: q === "eleven" ? [eleventh] : firstTen };
      }
      return defaults(method, url.pathname, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: "Edit assignees" }));
    const search = await screen.findByRole("textbox", { name: "Search people" });
    await user.type(search, "eleven");
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "eleven" }));
    await waitFor(() =>
      expect(h.calls.some((c) => c.method === "PATCH" && c.path.endsWith("/issues/3"))).toBe(true),
    );
    const patch = h.calls.find((c) => c.method === "PATCH")!;
    expect(patch.body).toMatchObject({ assignees: [eleventh.id] });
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

describe("Sub-issues", () => {
  const subSection = () => document.querySelector('[data-name="Sub-issues"]') as HTMLElement;

  it("lists sub-issues with state, title, key, pull request and assignee; 'of' stays in the head", async () => {
    resetServer({
      children: ISSUES.filter((i) => [8, 9, 10].includes(i.number)),
      sub_issues: subIssues(3, 1),
    });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const section = subSection();
    expect(within(section).getByRole("heading", { name: /Sub-issues/ })).toBeInTheDocument();
    expect(within(section).getByTitle("Sub-issues")).toHaveTextContent("1 of 3");
    expect(within(section).getByRole("link", { name: "Change fct_revenue" })).toHaveAttribute(
      "href",
      "/pipelines/acme/issues/EG-9",
    );
    expect(within(section).getByText("EG-8")).toBeInTheDocument();
    expect(within(section).getByText("EG-9")).toBeInTheDocument();
    expect(within(section).getByText("EG-10")).toBeInTheDocument();
    const row9 = section.querySelector('[data-name="sub EG-9"]') as HTMLElement;
    // The issue's own state and its pull request's.
    expect(within(row9).getAllByRole("img", { name: "Open" })).toHaveLength(2);
    expect(within(row9).getByRole("link", { name: "Open, #50" })).toHaveAttribute("href", "/pipelines/acme/changes/p1/50");
    expect(within(row9).getByRole("img", { name: "minh" })).toBeInTheDocument();
    const header = document.querySelector("header")!;
    expect(within(header).getByTitle("Sub-issues")).toHaveTextContent("1 / 3");
  });

  it("reads a pull request's stage in the name and title of its link, and shows only the number", async () => {
    const child = (number: number, over: Parameters<typeof pullRef>[0]) => ({
      ...ISSUES.find((i) => i.number === 9)!,
      number,
      key: `EG-${number}`,
      title: `Child ${number}`,
      pull_requests: [pullRef({ state: "merged", title: "A change", ...over })],
    });
    resetServer({
      children: [
        child(21, { number: 45, delivery: "production" }),
        child(22, { number: 46, delivery: "staging" }),
        child(23, { number: 47, delivery: "reverted", reverted_by: 55 }),
        child(24, { number: 48, delivery: "pending" }),
      ],
      sub_issues: subIssues(4, 4),
    });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    for (const [key, name, title] of [
      ["EG-21", "Merged, live in production, #45", "A change · Live in production"],
      ["EG-22", "Merged, in staging, #46", "A change · In staging"],
      ["EG-23", "Merged, reverted by #55, #47", "A change · Reverted by #55"],
      ["EG-24", "Merged, #48", "A change"],
    ] as const) {
      const row = subSection().querySelector(`[data-name="sub ${key}"]`) as HTMLElement;
      const link = within(row).getByRole("link", { name });
      expect(link).toHaveAttribute("title", title);
      expect(link).toHaveTextContent(/^#4\d$/);
      expect(within(link).getByRole("img", { name: name.replace(/, #4\d$/, "") })).toBeInTheDocument();
    }
  });

  it("Create sub-issue opens the dialog with the parent set and Task preset, creates under it and opens the child", async () => {
    const user = userEvent.setup();
    resetServer({ children: ISSUES.filter((i) => [8, 9, 10].includes(i.number)), sub_issues: subIssues(3, 1) });
    let posted: unknown;
    h.reply = (method, path, body) => {
      if (method === "POST" && path === "/ws/acme/dbt/plan/issues") {
        posted = body;
        return issueDetail({ number: 11, key: "EG-11", title: "A new sub task", parent: parentOf(3) });
      }
      if (method === "GET" && path === "/ws/acme/dbt/plan/issues/11") {
        return issueDetail({ number: 11, key: "EG-11", title: "A new sub task", parent: parentOf(3) });
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(subSection()).getByRole("button", { name: "Create sub-issue" }));
    const dialog = await screen.findByRole("dialog", { name: "Create sub-issue" });
    expect(within(dialog).getByRole("combobox")).toHaveTextContent("Task");
    await user.type(within(dialog).getByLabelText("Add a title"), "A new sub task");
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(posted).toMatchObject({ title: "A new sub task", type: "task", parent: 3 }));
    await waitFor(() => expect(screen.getByTestId("loc")).toHaveTextContent("/pipelines/acme/issues/EG-11"));
    expect(patchCalls()).toHaveLength(0);
  });

  it("Add existing issue searches through the API and leaves out the issue, its parents and its descendants", async () => {
    const user = userEvent.setup();
    resetServer({ children: ISSUES.filter((i) => [8, 9, 10].includes(i.number)), sub_issues: subIssues(3, 1) });
    let patched: { path: string; body: unknown } | null = null;
    h.reply = (method, path, body) => {
      const url = new URL(path, "http://x");
      if (method === "GET" && url.pathname === "/ws/acme/dbt/plan/issues") {
        if (url.searchParams.get("q") === "rates") return issuePage([ISSUES[3]!], 6, 2);
        return issuePage(ISSUES, 6, 2);
      }
      if (method === "PATCH" && /^\/ws\/acme\/dbt\/plan\/issues\/\d+$/.test(url.pathname)) {
        patched = { path: url.pathname, body };
        return issueDetail({ number: 4, key: "EG-4", title: "Load exchange rates every day", parent: parentOf(3) });
      }
      return defaults(method, url.pathname, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const section = subSection();
    await user.click(within(section).getByRole("button", { name: "Add existing issue" }));
    const search = await screen.findByRole("textbox", { name: "Search issues to add" });
    // The issue itself, its parent and its children are not offered.
    expect(await screen.findByRole("menuitem", { name: /Load exchange rates every day/ })).toBeInTheDocument();
    for (const hidden of [/Book refunds on the day of the order/, /Revenue figures Finance can trust/, /Agree on the rule with Finance/, /Change fct_revenue/]) {
      expect(screen.queryByRole("menuitem", { name: hidden })).not.toBeInTheDocument();
    }
    await user.type(search, "rates");
    await waitFor(() =>
      expect(h.calls.some((c) => c.method === "GET" && c.path.includes("/dbt/plan/issues?") && c.path.includes("q=rates"))).toBe(
        true,
      ),
    );
    await user.click(await screen.findByRole("menuitem", { name: /Load exchange rates every day/ }));
    await waitFor(() => expect(patched).not.toBeNull());
    expect(patched!.path).toBe("/ws/acme/dbt/plan/issues/4");
    expect(patched!.body).toMatchObject({ parent: 3 });
  });

  it("takes a sub-issue out by clearing its parent", async () => {
    const user = userEvent.setup();
    resetServer({ children: ISSUES.filter((i) => [8, 9, 10].includes(i.number)), sub_issues: subIssues(3, 1) });
    let patched: { path: string; body: unknown } | null = null;
    h.reply = (method, path, body) => {
      if (method === "PATCH" && path === "/ws/acme/dbt/plan/issues/10") {
        patched = { path, body };
        return issueDetail({ number: 10, key: "EG-10", title: "Rebuild the last 90 days once", parent: null });
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(subSection()).getByRole("button", { name: "Remove EG-10 from sub-issues" }));
    await waitFor(() => expect(patched).not.toBeNull());
    expect(patched!.body).toMatchObject({ parent: null });
  });

  it.each([
    ["plan_children_limit", "An issue can have at most 100 sub-issues."],
    ["plan_depth_limit", "Sub-issues can be at most 8 levels deep."],
    ["plan_parent_cycle", "That parent would make a cycle: this issue is already above it."],
  ])("a refused add (%s) is said in plain words under Sub-issues", async (code, sentence) => {
    const user = userEvent.setup();
    resetServer({ children: [], sub_issues: subIssues(0, 0) });
    h.reply = (method, path, body) => {
      if (method === "PATCH" && /^\/ws\/acme\/dbt\/plan\/issues\/\d+$/.test(path)) {
        return new ApiError(409, "", code, { error: "", code });
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(subSection()).getByRole("button", { name: "Add existing issue" }));
    await user.click(await screen.findByRole("menuitem", { name: /Load exchange rates every day/ }));
    expect(await within(subSection()).findByRole("alert")).toHaveTextContent(sentence);
  });
});

describe("Issue timeline", () => {
  const replyTimeline = (entries: DbtPlanningTimelineEntry[]) => {
    h.reply = (method, path, body) => {
      if (method === "GET" && new URL(path, "http://x").pathname === "/ws/acme/dbt/plan/issues/3/timeline") {
        return timelinePage(entries);
      }
      return defaults(method, path, body);
    };
  };
  const activity = () => document.querySelector('[data-name="Activity"]') as HTMLElement;

  it("shows all 18 events and the comments with icon and sentence, and the deleted one keeps its place", async () => {
    replyTimeline(TIMELINE_FIXTURE);
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const section = activity();
    await waitFor(() => expect(section.querySelectorAll('[data-name^="event "]')).toHaveLength(18));
    expect(within(section).getByRole("heading", { name: "Comments" })).toBeInTheDocument();
    for (const row of Array.from(section.querySelectorAll('[data-name^="event "]'))) {
      expect(row.querySelector("svg"), "every event has an icon").not.toBeNull();
    }
    const text = section.textContent ?? "";
    expect(text).toContain("Minh added label urgent");
    expect(text).toContain("Minh removed label bug");
    expect(text).toContain("Minh assigned Lan");
    expect(text).toContain("Minh unassigned Ha");
    expect(text).toContain("Lan changed the type from Bug to Task");
    expect(text).toContain("Lan changed the milestone from 2027-01 to 2027-02");
    expect(text).toContain("Minh changed the status from Todo to In progress");
    expect(text).toContain("Lan changed the title from “Revenue figures” to “Revenue figures Finance can trust”");
    expect(text).toContain("Minh edited the description");
    expect(text).toContain("Lan changed the parent issue from EG-1 to EG-3");
    expect(text).toContain("Minh added sub-issue Rebuild the last 90 days once");
    expect(text).toContain("Minh removed sub-issue Rebuild the last 90 days once");
    expect(text).toContain("Lan closed this as completed in #50");
    expect(text).toContain("Lan reopened this");
    expect(text).toContain("Minh linked a pull request that will close this issue");
    expect(text).toContain("Minh removed a link to a pull request");
    expect(text).toContain("Minh created the branch 9-change-fct-revenue");
    expect(text).toContain("Minh removed the branch 9-change-fct-revenue from this issue");
    expect(text).toContain("Finance closes the month on the 10th, so this has to be live before that.");
    expect(text).toContain("This comment was deleted.");
    const deleted = section.querySelector('[data-name="comment deleted"]') as HTMLElement;
    expect(deleted).not.toBeNull();
    expect(within(deleted).queryByRole("button", { name: "Edit comment" })).not.toBeInTheDocument();
  });

  it("says deleted people, labels and milestones in plain words; an unknown event does not break; a merge-close without cr:read says so", async () => {
    const base = timelineEntry({ id: "x", kind: "event", body_md: null });
    replyTimeline([
      { ...base, id: "1", event: "unlabeled", data: { from: null, to: null, label: null, person: null, milestone_from: null, milestone_to: null, issue: null, reason: null, branch: null, by_pull_request: false } },
      { ...base, id: "2", event: "assigned", data: { from: null, to: null, label: null, person: null, milestone_from: null, milestone_to: null, issue: null, reason: null, branch: null, by_pull_request: false } },
      { ...base, id: "3", event: "milestone_changed", data: { from: null, to: null, label: null, person: null, milestone_from: null, milestone_to: null, issue: null, reason: null, branch: null, by_pull_request: false } },
      { ...base, id: "4", event: "future_event" as never, data: null },
      { ...base, id: "5", event: "closed", actor: null, pull_request: null, data: { from: null, to: null, label: null, person: null, milestone_from: null, milestone_to: null, issue: null, reason: "completed", branch: null, by_pull_request: true } },
      { ...base, id: "6", event: "closed", pull_request: null, data: { from: null, to: null, label: null, person: null, milestone_from: null, milestone_to: null, issue: null, reason: "completed", branch: null, by_pull_request: false } },
      { ...base, id: "7", event: "closed", pull_request: null, data: { from: null, to: null, label: null, person: null, milestone_from: null, milestone_to: null, issue: null, reason: "completed", branch: null, by_pull_request: true } },
      { ...base, id: "8", event: "closed", actor: null, pull_request: null, data: { from: null, to: null, label: null, person: null, milestone_from: null, milestone_to: null, issue: null, reason: "completed", branch: null, by_pull_request: false } },
    ]);
    h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const section = activity();
    await waitFor(() => expect(section.querySelectorAll('[data-name^="event "]')).toHaveLength(8));
    const text = section.textContent ?? "";
    expect(text).toContain("minh removed a deleted label");
    expect(text).toContain("minh assigned a deleted user");
    expect(text).toContain("deleted milestone");
    expect(text).toContain("minh updated this issue");
    expect(text).toContain("A pull request closed this issue as completed");
    expect(text).toContain("minh closed this as completed by a pull request");
    expect(text).toContain("minh closed this as completed");
    expect(text).toContain("Deleted user closed this as completed");
    expect(text.match(/A pull request closed this issue as completed/g)).toHaveLength(1);
  });

  it("a text link, a webhook merge and a hidden pull request merge carry no name in front", async () => {
    const base = timelineEntry({ id: "x", kind: "event", body_md: null });
    const closed = (by: boolean) => ({
      from: null,
      to: null,
      label: null,
      person: null,
      milestone_from: null,
      milestone_to: null,
      issue: null,
      reason: "completed" as const,
      branch: null,
      by_pull_request: by,
    });
    replyTimeline([
      { ...base, id: "link", event: "pull_request_linked", actor: null, pull_request: PR_50, data: closed(false) },
      { ...base, id: "unlink", event: "pull_request_unlinked", actor: null, pull_request: PR_50, data: closed(false) },
      { ...base, id: "webhook", event: "closed", actor: null, pull_request: PR_50, data: closed(true) },
      { ...base, id: "hidden", event: "closed", actor: null, pull_request: null, data: closed(true) },
      { ...base, id: "deleted", event: "closed", actor: null, pull_request: null, data: closed(false) },
    ]);
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const section = activity();
    await waitFor(() => expect(section.querySelectorAll('[data-name^="event "]')).toHaveLength(5));
    const text = section.textContent ?? "";
    expect(text).toContain("A pull request that will close this issue was linked: #50");
    expect(text).toContain("A pull request that will close this issue was unlinked: #50");
    expect(text).not.toContain("Deleted user linked");
    expect(text).not.toContain("Deleted user removed");
    expect(text).toContain("A pull request closed this issue as completed: #50");
    expect(text).not.toContain("Deleted user closed this as completed in");
    expect(text).toContain("A pull request closed this issue as completed");
    expect(text).toContain("Deleted user closed this as completed");
    expect(text.match(/Deleted user/g)).toHaveLength(1);
  });

  it("does not join two events of the same person and minute", async () => {
    const base = timelineEntry({ id: "x", kind: "event", body_md: null });
    const at = "2026-12-29T01:00:00Z";
    replyTimeline([
      { ...base, id: "1", event: "labeled", created_at: at, data: { from: null, to: null, label: LABELS[0]!, person: null, milestone_from: null, milestone_to: null, issue: null, reason: null, branch: null, by_pull_request: false } },
      { ...base, id: "2", event: "unlabeled", created_at: at, data: { from: null, to: null, label: LABELS[1]!, person: null, milestone_from: null, milestone_to: null, issue: null, reason: null, branch: null, by_pull_request: false } },
    ]);
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await waitFor(() => expect(activity().querySelectorAll('[data-name^="event "]')).toHaveLength(2));
  });

  it("loads the next page from the cursor", async () => {
    const user = userEvent.setup();
    const first = TIMELINE_FIXTURE.slice(0, 1);
    const second = TIMELINE_FIXTURE.slice(1, 2);
    h.reply = (method, path, body) => {
      const url = new URL(path, "http://x");
      if (method === "GET" && url.pathname === "/ws/acme/dbt/plan/issues/3/timeline") {
        if (url.searchParams.get("cursor") === "c2") return timelinePage(second, null);
        return timelinePage(first, "c2");
      }
      return defaults(method, url.pathname, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const section = activity();
    await waitFor(() => expect(section.querySelectorAll('[data-name^="event "]')).toHaveLength(1));
    await user.click(await within(section).findByRole("button", { name: /more entries/i }));
    await waitFor(() => expect(section.querySelectorAll('[data-name^="event "]')).toHaveLength(2));
    expect(
      h.calls.some((c) => c.method === "GET" && c.path.includes("/timeline?") && c.path.includes("cursor=c2")),
    ).toBe(true);
  });

  it("a failed timeline shows its own error and Retry while the rest of the page stays", async () => {
    const user = userEvent.setup();
    let fail = true;
    h.reply = (method, path, body) => {
      if (method === "GET" && new URL(path, "http://x").pathname === "/ws/acme/dbt/plan/issues/3/timeline") {
        if (fail) return new ApiError(400, "Timeline is unavailable.", "invalid_input");
        return timelinePage(TIMELINE_FIXTURE.slice(0, 1));
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const section = activity();
    expect(await within(section).findByRole("alert")).toHaveTextContent("Timeline is unavailable.");
    expect(screen.getByLabelText("Comment")).toBeInTheDocument();
    fail = false;
    await user.click(within(section).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(section.querySelectorAll('[data-name^="event "]')).toHaveLength(1));
  });
});

describe("Comments", () => {
  const commentArea = () => screen.getByLabelText("Comment") as HTMLTextAreaElement;

  it("sends a comment as Markdown, shows it, and calls nothing on an empty box", async () => {
    const user = userEvent.setup();
    const entries: DbtPlanningTimelineEntry[] = [timelineEntry()];
    h.reply = (method, path, body) => {
      if (method === "GET" && new URL(path, "http://x").pathname === "/ws/acme/dbt/plan/issues/3/timeline") {
        return timelinePage(entries);
      }
      if (method === "POST" && path === "/ws/acme/dbt/plan/issues/3/comments") {
        const posted = timelineEntry({
          id: "new-comment",
          actor: PERSON.lan,
          body_md: (body as { body_md: string }).body_md,
          can_edit: true,
          can_delete: true,
        });
        entries.push(posted);
        return posted;
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await screen.findByRole("heading", { name: "Add a comment" });
    await user.click(screen.getByRole("button", { name: "Comment" }));
    expect(h.calls.filter((c) => c.method === "POST")).toHaveLength(0);

    fireEvent.change(commentArea(), { target: { value: "Done; see EG-9 and [bad](javascript:alert(1))" } });
    await user.click(screen.getByRole("button", { name: "Comment" }));
    await waitFor(() =>
      expect(h.calls.some((c) => c.method === "POST" && c.path.endsWith("/issues/3/comments"))).toBe(true),
    );
    const post = h.calls.find((c) => c.method === "POST")!;
    expect(post.body).toEqual({ body_md: "Done; see EG-9 and [bad](javascript:alert(1))" });
    const posted = await waitFor(() => {
      const row = document.querySelector('[data-name="comment new-comment"]') as HTMLElement | null;
      expect(row).not.toBeNull();
      return row!;
    });
    expect(within(posted).getByRole("link", { name: "EG-9" })).toBeInTheDocument();
    expect(within(posted).queryByRole("link", { name: "bad" })).not.toBeInTheDocument();
    expect(commentArea()).toHaveValue("");
    expect(Object.keys(sessionStorage).some((k) => k.endsWith(":acme:3:comment"))).toBe(false);
  });

  it("a failed send keeps the text and the draft, and shows the server's message", async () => {
    const user = userEvent.setup();
    h.reply = (method, path, body) => {
      if (method === "POST" && path === "/ws/acme/dbt/plan/issues/3/comments") {
        return new ApiError(422, "The comment is too long.", "plan_text_too_long", {
          error: "The comment is too long.",
          code: "plan_text_too_long",
        });
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(commentArea(), "Keep this comment");
    await user.click(screen.getByRole("button", { name: "Comment" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The comment is too long.");
    expect(commentArea()).toHaveValue("Keep this comment");
    const commentKey = Object.keys(sessionStorage).find((k) => k.endsWith(":acme:3:comment"));
    expect(commentKey).toBeDefined();
    expect(sessionStorage.getItem(commentKey!)).toBe("Keep this comment");
  });

  it("text typed while a comment is being sent is kept", async () => {
    const user = userEvent.setup();
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    h.reply = async (method, path, body) => {
      if (method === "POST" && path === "/ws/acme/dbt/plan/issues/3/comments") {
        await gate;
        return timelineEntry({ id: "sent", body_md: (body as { body_md: string }).body_md });
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(commentArea(), "First line");
    await user.click(screen.getByRole("button", { name: "Comment" }));
    await waitFor(() => expect(h.calls.filter((c) => c.method === "POST")).toHaveLength(1));
    await user.type(commentArea(), " plus more");
    expect(commentArea()).toHaveValue("First line plus more");
    release();
    await waitFor(() => expect(screen.getByRole("button", { name: "Comment" })).toBeEnabled());
    expect(commentArea()).toHaveValue(" plus more");
    const key = Object.keys(sessionStorage).find((k) => k.endsWith(":acme:3:comment"));
    expect(key).toBeDefined();
    expect(sessionStorage.getItem(key!)).toBe(" plus more");
  });

  it("keeps a draft per workspace and issue, restores it on return and warns on reload", async () => {
    const user = userEvent.setup();
    const first = renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(commentArea(), "Unsaved comment");
    const commentKey = Object.keys(sessionStorage).find((k) => k.endsWith(":acme:3:comment"));
    expect(commentKey).toContain(PERSON.lan.id);
    expect(sessionStorage.getItem(commentKey!)).toBe("Unsaved comment");
    const beforeunload = new Event("beforeunload", { cancelable: true });
    fireEvent(window, beforeunload);
    expect(beforeunload.defaultPrevented).toBe(true);
    first.unmount();

    renderPage();
    await waitFor(() => expect(screen.getByLabelText("Comment")).toHaveValue("Unsaved comment"));

    // Another issue keeps its own empty box.
    resetServer({ number: 4, key: "EG-4", title: "Load exchange rates every day", parent: null, children: [] });
    cleanup();
    renderPage("/pipelines/acme/issues/EG-4");
    expect(await screen.findByLabelText("Comment")).toHaveValue("");
  });

  it("keeps drafts under the signed-in user, clears them on sign-out, and another person in the tab starts empty", async () => {
    const user = userEvent.setup();
    const first = renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(commentArea(), "Lan's draft");
    const drafts = () => Object.keys(sessionStorage).filter((k) => k.startsWith("egret-plan-draft:"));
    expect(drafts()).toHaveLength(1);
    expect(drafts()[0]).toContain(PERSON.lan.id);
    expect(drafts()[0]).toContain("acme");
    expect(drafts()[0]).toContain(":comment");
    first.unmount();

    announceSignOut();
    expect(drafts()).toHaveLength(0);

    h.reply = (method, path, body) => {
      if (method === "GET" && path === "/auth/me") {
        return { user_id: PERSON.minh.id, email: "minh@example.com", platform_roles: [], permissions: [] };
      }
      return defaults(method, path, body);
    };
    renderPage();
    expect(await screen.findByLabelText("Comment")).toHaveValue("");
    expect(drafts()).toHaveLength(0);
  });

  it("drops a person's draft when the identity changes without a sign-out", async () => {
    const user = userEvent.setup();
    const first = renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(commentArea(), "Still typing as Lan");
    expect(sessionStorage.length).toBeGreaterThan(0);
    first.unmount();

    h.reply = (method, path, body) => {
      if (method === "GET" && path === "/auth/me") {
        return { user_id: PERSON.minh.id, email: "minh@example.com", platform_roles: [], permissions: [] };
      }
      return defaults(method, path, body);
    };
    renderPage();
    expect(await screen.findByLabelText("Comment")).toHaveValue("");
    expect(Object.keys(sessionStorage).filter((k) => k.startsWith("egret-plan-draft:"))).toHaveLength(0);
  });

  it("Ctrl+Enter sends, Enter alone does not, and an IME composition does not send", async () => {
    const user = userEvent.setup();
    let posts = 0;
    h.reply = (method, path, body) => {
      if (method === "POST" && path === "/ws/acme/dbt/plan/issues/3/comments") {
        posts += 1;
        return timelineEntry({ id: "posted", body_md: (body as { body_md: string }).body_md });
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const area = commentArea();
    await user.type(area, "Line one");
    await user.keyboard("{Enter}");
    fireEvent.compositionStart(area);
    await user.keyboard("{Control>}{Enter}{/Control}");
    fireEvent.compositionEnd(area);
    expect(posts).toBe(0);
    fireEvent.keyDown(area, { key: "Enter", ctrlKey: true, isComposing: true });
    expect(posts).toBe(0);
    await user.keyboard("{Control>}{Enter}{/Control}");
    await waitFor(() => expect(posts).toBe(1));
  });

  it("edits and deletes a comment by its rights, and a deleted comment keeps its place", async () => {
    const user = userEvent.setup();
    let entries: DbtPlanningTimelineEntry[] = [
      timelineEntry({
        id: "c1",
        body_md: "Original text",
        can_edit: true,
        can_delete: true,
      }),
      timelineEntry({ id: "c2", body_md: "Other person's comment", can_edit: false, can_delete: false }),
    ];
    h.reply = (method, path, body) => {
      if (method === "GET" && new URL(path, "http://x").pathname === "/ws/acme/dbt/plan/issues/3/timeline") {
        return timelinePage(entries);
      }
      if (method === "PATCH" && path === "/ws/acme/dbt/plan/comments/c1") {
        const updated = { ...entries[0]!, body_md: (body as { body_md: string }).body_md, edited_at: ago(0) };
        entries = [updated, entries[1]!];
        return updated;
      }
      if (method === "DELETE" && path === "/ws/acme/dbt/plan/comments/c1") {
        entries = [{ ...entries[0]!, deleted: true, body_md: null, can_edit: false, can_delete: false }, entries[1]!];
        return undefined;
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const section = document.querySelector('[data-name="Activity"]') as HTMLElement;
    expect(await within(section).findByText("Original text")).toBeInTheDocument();
    expect(within(section).getAllByRole("button", { name: "Edit comment" })).toHaveLength(1);
    expect(within(section).getAllByRole("button", { name: "Delete comment" })).toHaveLength(1);

    await user.click(within(section).getByRole("button", { name: "Edit comment" }));
    const editor = screen.getByRole("textbox", { name: "Edit comment" });
    expect(editor).toHaveValue("Original text");
    await user.clear(editor);
    await user.type(editor, "Edited text");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(h.calls.some((c) => c.method === "PATCH" && c.path === "/ws/acme/dbt/plan/comments/c1")).toBe(true),
    );
    expect(h.calls.find((c) => c.method === "PATCH")!.body).toEqual({ body_md: "Edited text" });
    expect(await within(section).findByText("Edited text")).toBeInTheDocument();

    await user.click(within(section).getByRole("button", { name: "Delete comment" }));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("Delete this comment?");
    await user.click(within(dialog).getByRole("button", { name: "Delete" }));
    await waitFor(() =>
      expect(h.calls.some((c) => c.method === "DELETE" && c.path === "/ws/acme/dbt/plan/comments/c1")).toBe(true),
    );
    expect(await within(section).findByText("This comment was deleted.")).toBeInTheDocument();
    expect(within(section).getByText("Other person's comment")).toBeInTheDocument();
  });
});

describe("Close and reopen", () => {
  it("Close issue sends completed without asking about open sub-issues; the badge becomes Closed", async () => {
    const user = userEvent.setup();
    resetServer({ state: "open", status: "in_progress", close_reason: null, sub_issues: subIssues(3, 0) });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: "Close issue" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toMatchObject({ status: "done", close_reason: "completed" });
    expect(await screen.findByText("Closed")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("a closed completed sub-issue has a purple check, not green", async () => {
    resetServer({ children: ISSUES.filter((i) => [7, 8, 9].includes(i.number)) });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const row = document.querySelector('[data-name="sub EG-7"]') as HTMLElement;
    const icon = within(row).getByRole("img", { name: "Closed" });
    expect(icon.querySelector("svg")?.getAttribute("class")).toContain("text-issue-closed");
  });

  it("Close issue and its arrow are one joined split button", async () => {
    resetServer({ state: "open", status: "in_progress", close_reason: null });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const close = screen.getByRole("button", { name: "Close issue" });
    const arrow = screen.getByRole("button", { name: "Close with a reason" });
    expect(close.parentElement).toBe(arrow.parentElement);
    expect(close.parentElement?.className).toContain("inline-flex");
    expect(close.className).toContain("rounded-r-none");
    expect(arrow.className).toContain("rounded-l-none");
  });

  it("the close menu offers Completed, Not planned and Duplicate", async () => {
    const user = userEvent.setup();
    resetServer({ state: "open", status: "in_progress", close_reason: null });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: "Close with a reason" }));
    expect(await screen.findByRole("menuitem", { name: /Completed/ })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: /Not planned/ })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: /Duplicate/ })).toBeInTheDocument();
    await user.click(screen.getByRole("menuitem", { name: /Not planned/ }));
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toMatchObject({ status: "done", close_reason: "not_planned" });
    expect(await screen.findByText("Closed as not planned")).toBeInTheDocument();
  });

  it("Close with comment sends the comment first, then closes", async () => {
    const user = userEvent.setup();
    resetServer({ state: "open", status: "in_progress", close_reason: null });
    h.reply = (method, path, body) => {
      if (method === "POST" && path === "/ws/acme/dbt/plan/issues/3/comments") {
        return timelineEntry({ id: "closing", body_md: (body as { body_md: string }).body_md, actor: PERSON.lan });
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(screen.getByLabelText("Comment"), "Fixed by EG-9");
    const button = screen.getByRole("button", { name: "Close with comment" });
    await user.click(button);
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    const writes = h.calls.filter((c) => c.method === "POST" || c.method === "PATCH");
    expect(writes.map((c) => c.path)).toEqual([
      "/ws/acme/dbt/plan/issues/3/comments",
      "/ws/acme/dbt/plan/issues/3",
    ]);
    expect(writes[0]!.body).toEqual({ body_md: "Fixed by EG-9" });
    expect(writes[1]!.body).toMatchObject({ status: "done", close_reason: "completed" });
    expect(screen.getByLabelText("Comment")).toHaveValue("");
  });

  it("a failed comment before closing keeps the text and sends no close", async () => {
    const user = userEvent.setup();
    resetServer({ state: "open", status: "in_progress", close_reason: null });
    h.reply = (method, path, body) => {
      if (method === "POST" && path === "/ws/acme/dbt/plan/issues/3/comments") {
        return new ApiError(429, "Too many comments. Try again in a minute.", "rate_limited");
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(screen.getByLabelText("Comment"), "Keep me for later");
    await user.click(screen.getByRole("button", { name: "Close with comment" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Too many comments. Try again in a minute.");
    expect(patchCalls()).toHaveLength(0);
    expect(screen.getByLabelText("Comment")).toHaveValue("Keep me for later");
  });

  it("Reopen issue sends Todo and the badge becomes Open", async () => {
    const user = userEvent.setup();
    resetServer({ state: "closed", status: "done", close_reason: "completed", closed_by: PERSON.lan, closed_at: ago(1) });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: "Reopen issue" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toMatchObject({ status: "todo" });
    expect(await screen.findByText("Open")).toBeInTheDocument();
  });
});

describe("Delete issue and Development", () => {
  it("Delete is in the More actions menu, says sub-issues become top issues, and goes back to Issues", async () => {
    const user = userEvent.setup();
    resetServer({ viewer: { can_edit: true, can_delete: true, can_link: true, can_create_branch: false, branch_projects: null, branch_name: null } });
    h.reply = (method, path, body) => {
      if (method === "DELETE" && path === "/ws/acme/dbt/plan/issues/3") return undefined;
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: "More actions" }));
    await user.click(await screen.findByRole("menuitem", { name: "Delete issue" }));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent(/sub-issues become top issues/i);
    await user.click(within(dialog).getByRole("button", { name: "Delete" }));
    await waitFor(() =>
      expect(h.calls.some((c) => c.method === "DELETE" && c.path === "/ws/acme/dbt/plan/issues/3")).toBe(true),
    );
    expect(await screen.findByText("Issues list")).toBeInTheDocument();
  });

  const development = () => {
    const el = document.querySelector('[data-name="Development"]');
    expect(el).not.toBeNull();
    return el as HTMLElement;
  };

  it("shows each linked pull request's state icon and name, and a project name only when there are several", async () => {
    resetServer({
      pull_requests: [
        pullRef({ number: 50, state: "open", project: { id: "p1", name: "Core data" }, href: "/pipelines/acme/changes/p1/50" }),
        pullRef({ number: 51, state: "draft", title: "Draft work", project: { id: "p2", name: "Ops" }, href: "/pipelines/acme/changes/p2/51" }),
        pullRef({ number: 52, state: "merged", title: "Old merge", project: { id: "p1", name: "Core data" }, href: "/pipelines/acme/changes/p1/52" }),
        pullRef({ number: 53, state: "closed", title: "Old close", project: { id: "p1", name: "Core data" }, href: "/pipelines/acme/changes/p1/53" }),
      ],
      pull_requests_count: 4,
    });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const dev = development();
    expect(within(dev).getByRole("img", { name: "Open" })).toBeInTheDocument();
    expect(within(dev).getByRole("img", { name: "Draft" })).toBeInTheDocument();
    expect(within(dev).getByRole("img", { name: "Merged" })).toBeInTheDocument();
    expect(within(dev).getByRole("img", { name: "Closed" })).toBeInTheDocument();
    expect(within(dev).getByRole("link", { name: /#50/ })).toHaveAttribute("href", "/pipelines/acme/changes/p1/50");
    expect(within(dev).getByText("#50 · Core data")).toBeInTheDocument();
    expect(within(dev).getByText("#51 · Ops")).toBeInTheDocument();
  });

  const staged = (number: number, over: Parameters<typeof pullRef>[0]) =>
    pullRef({
      number,
      state: "merged",
      title: `Change ${number}`,
      project: { id: "p1", name: "Core data" },
      href: `/pipelines/acme/changes/p1/${number}`,
      ...over,
    });
  const lineOf = (number: number) =>
    within(development()).getByRole("link", { name: new RegExp(`#${number} `) }).parentElement!;

  it("says the number under each title, with where a merged change is running when known", async () => {
    projectsData = [projectDto({ id: "p1", name: "Core data" })];
    const pulls = [
      staged(45, { delivery: "production" }),
      staged(46, { delivery: "staging" }),
      staged(47, { delivery: "reverted", reverted_by: 55 }),
      staged(48, { delivery: "merged" }),
      staged(49, { delivery: "pending" }),
      staged(51, { delivery: null }),
    ];
    resetServer({ pull_requests: pulls, pull_requests_count: pulls.length });
    projectsData = [projectDto({ id: "p1", name: "Core data" })];
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    expect(within(lineOf(45)).getByText("#45 · Live in production")).toHaveClass("text-muted-foreground");
    expect(within(lineOf(46)).getByText("#46 · In staging")).toBeInTheDocument();
    expect(within(lineOf(47)).getByText("#47 · Reverted by #55")).toBeInTheDocument();
    for (const n of [48, 49, 51]) expect(within(lineOf(n)).getByText(`#${n}`)).toBeInTheDocument();
    // The number is on the second line only; the link still says it to a screen reader.
    const link = within(development()).getByRole("link", { name: "#45 Change 45" });
    expect(link).toHaveTextContent(/^Change 45$/);
  });

  it("names the dbt project after the number when there are several", async () => {
    const pulls = [
      staged(45, { delivery: "production" }),
      staged(46, { delivery: null, project: { id: "p2", name: "Ops" } }),
    ];
    resetServer({ pull_requests: pulls, pull_requests_count: 2 });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    expect(within(lineOf(45)).getByText("#45 · Core data · Live in production")).toBeInTheDocument();
    expect(within(lineOf(46)).getByText("#46 · Ops")).toBeInTheDocument();
  });

  it("changes the line after a refetch and keeps the open menu", async () => {
    const user = userEvent.setup();
    resetServer({ pull_requests: [staged(45, { delivery: "staging" })], pull_requests_count: 1 });
    renderPage(undefined, true);
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(development()).getByRole("button", { name: "Edit development" }));
    await user.type(await screen.findByLabelText("Search pull requests"), "refund");
    current = { ...current, pull_requests: [staged(45, { delivery: "production" })] };
    // Not a user click: a pointer press outside would close the menu by itself.
    fireEvent.click(screen.getByText("Refetch"));
    await waitFor(() => expect(development()).toHaveTextContent("Live in production"));
    expect(screen.getByLabelText("Search pull requests")).toHaveValue("refund");
  });

  it("hides the dbt project name when only one project exists", async () => {
    resetServer({
      pull_requests: [pullRef({ number: 50, state: "open", project: { id: "p1", name: "Core data" } })],
      pull_requests_count: 1,
    });
    projectsData = [projectDto({ id: "p1", name: "Core data" })];
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    expect(within(development()).queryByText("Core data")).not.toBeInTheDocument();
  });

  it("a link from the description is checked, disabled and says why", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(development()).getByRole("button", { name: "Edit development" }));
    const option = await screen.findByRole("menuitemcheckbox", { name: /#50/ });
    expect(option).toHaveAttribute("aria-checked", "true");
    expect(option).toBeDisabled();
    expect(screen.getByText("Linked by the description. Edit it to remove the link.")).toBeInTheDocument();
  });

  it("without cr:read shows only the count of linked pull requests", async () => {
    h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
    resetServer({ pull_requests: null, pull_requests_count: 2 });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const dev = development();
    expect(within(dev).getByText("2 linked pull requests")).toBeInTheDocument();
    expect(within(dev).queryByRole("link", { name: /#/ })).not.toBeInTheDocument();
    expect(within(dev).queryByRole("button", { name: "Edit development" })).not.toBeInTheDocument();
  });

  it("without a GitHub connection says why and offers no link", async () => {
    resetServer({ pull_requests: [], pull_requests_count: 0, viewer: { can_edit: true, can_delete: true, can_link: false, can_create_branch: false, branch_projects: null, branch_name: null } });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    const dev = development();
    expect(within(dev).getByText("No dbt project here has a GitHub connection, so no pull request can be linked.")).toBeInTheDocument();
    expect(within(dev).queryByRole("button", { name: "Edit development" })).not.toBeInTheDocument();
    expect(screen.queryByText(/Create a branch/i)).not.toBeInTheDocument();
  });

  it("link and unlink a pull request from the Development menu", async () => {
    const user = userEvent.setup();
    resetServer({ pull_requests: [], pull_requests_count: 0 });
    h.reply = (method, path, body) => {
      if (method === "PUT" && path === "/ws/acme/dbt/plan/issues/3/pull-requests/p1/50") {
        current = {
          ...current,
          pull_requests: [pullRef({ number: 50, state: "open", from_description: false, project: { id: "p1", name: "Core data" } })],
          pull_requests_count: 1,
        };
        return current;
      }
      if (method === "DELETE" && path === "/ws/acme/dbt/plan/issues/3/pull-requests/p1/50") {
        current = { ...current, pull_requests: [], pull_requests_count: 0 };
        return undefined;
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(development()).getByRole("button", { name: "Edit development" }));
    const search = await screen.findByLabelText("Search pull requests");
    await user.type(search, "refund");
    const option = await screen.findByRole("menuitemcheckbox", { name: /#50/ });
    expect(option).toHaveAttribute("aria-checked", "false");
    await user.click(option);
    await waitFor(() => expect(h.calls.some((c) => c.method === "PUT" && c.path === "/ws/acme/dbt/plan/issues/3/pull-requests/p1/50")).toBe(true));
    await waitFor(() => expect(within(development()).getByRole("link", { name: /#50/ })).toBeInTheDocument());

    await user.click(within(development()).getByRole("button", { name: "Edit development" }));
    const linked = await screen.findByRole("menuitemcheckbox", { name: /#50/ });
    expect(linked).toHaveAttribute("aria-checked", "true");
    await user.click(linked);
    await waitFor(() => expect(h.calls.some((c) => c.method === "DELETE" && c.path === "/ws/acme/dbt/plan/issues/3/pull-requests/p1/50")).toBe(true));
    await waitFor(() => expect(within(development()).queryByRole("link", { name: /#50/ })).not.toBeInTheDocument());
  });

  it("an empty search in the Development menu says so", async () => {
    const user = userEvent.setup();
    resetServer({ pull_requests: [], pull_requests_count: 0 });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(development()).getByRole("button", { name: "Edit development" }));
    const search = await screen.findByLabelText("Search pull requests");
    await user.type(search, "no-such-pull-request");
    expect((await screen.findAllByText("Nothing to choose")).length).toBeGreaterThan(0);
  });

  it("shows Nothing to choose once when no project matches the search", async () => {
    const user = userEvent.setup();
    resetServer({ pull_requests: [], pull_requests_count: 0 });
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(development()).getByRole("button", { name: "Edit development" }));
    const search = await screen.findByLabelText("Search pull requests");
    await user.type(search, "no-such-pull-request");
    await waitFor(() => expect(screen.getAllByText("Nothing to choose")).toHaveLength(1));
  });

  it("a failed pull request list shows its error instead of Nothing to choose", async () => {
    const user = userEvent.setup();
    resetServer({ pull_requests: [], pull_requests_count: 0 });
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "GET" && (p === "/ws/acme/dbt/projects/p1/change-requests" || p === "/ws/acme/dbt/projects/p2/change-requests")) {
        return new ApiError(400, "Pull requests could not be listed.", "bad_request");
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(development()).getByRole("button", { name: "Edit development" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Pull requests could not be listed.");
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.queryByText("Nothing to choose")).not.toBeInTheDocument();
  });

  it("still lists the projects that loaded when another failed", async () => {
    const user = userEvent.setup();
    resetServer({ pull_requests: [], pull_requests_count: 0 });
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "GET" && p === "/ws/acme/dbt/projects/p1/change-requests") {
        return new ApiError(400, "Pull requests could not be listed.", "bad_request");
      }
      return defaults(method, path, body);
    };
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.click(within(development()).getByRole("button", { name: "Edit development" }));
    expect(await screen.findByRole("menuitemcheckbox", { name: /#60/ })).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Pull requests could not be listed.");
    expect(screen.queryByText("Nothing to choose")).not.toBeInTheDocument();
  });
});

describe("Create a branch", () => {
  const ALL_PERMS = ["dbt:read", "dbt:plan:read", "dbt:plan:write", "dbt:develop", "dbt:cr:read", "dbt:cr:create"];
  const CORE = { id: "p1", name: "Core data" };
  const OPS = { id: "p2", name: "Ops" };
  const NAME = "3-book-refunds-on-the-day-of-the-order";
  const PATH = "/ws/acme/dbt/plan/issues/3/branches";
  const development = () => document.querySelector('[data-name="Development"]') as HTMLElement;
  const posts = () => h.calls.filter((c) => c.method === "POST" && c.path === PATH);
  const branch = (name: string, studio_href: string | null = null) => ({
    project: CORE,
    name,
    git_command: `git fetch && git switch ${name}`,
    studio_href,
  });
  const writer = (projects = [CORE]) => ({
    can_edit: true,
    can_delete: true,
    can_link: true,
    can_create_branch: projects.length > 0,
    branch_projects: projects,
    branch_name: NAME,
  });

  /** The server answers the create call with `answer`; a 201 also puts the branch on the issue. */
  function serve(answer: (body: { name?: string }) => unknown) {
    h.reply = (method, path, body) => {
      if (method === "POST" && path === PATH) return answer(body as { name?: string });
      return defaults(method, path, body);
    };
  }
  const created = (body: { name?: string }) => {
    const made = branch(body.name ?? NAME);
    current = { ...current, branches: [made] };
    return new Response(JSON.stringify(made), { status: 201 });
  };

  async function open(over: Partial<DbtPlanningIssueDetail> = {}) {
    resetServer({ pull_requests: [], pull_requests_count: 0, viewer: writer(), ...over });
    renderPage();
    await screen.findByRole("heading", { name: "Development" });
  }

  beforeEach(() => {
    h.perms = new Set(ALL_PERMS);
  });

  it("creates the suggested branch once on a double click and then shows it", async () => {
    let release: () => void = () => {};
    const gate = new Promise<void>((done) => (release = done));
    serve(async (body) => {
      await gate;
      return created(body);
    });
    await open();
    const user = userEvent.setup();
    await user.click(within(development()).getByRole("button", { name: "Create a branch" }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByLabelText("Branch name")).toHaveValue(NAME);
    expect(within(dialog).queryByLabelText("dbt project")).not.toBeInTheDocument();
    const submit = within(dialog).getByRole("button", { name: "Create branch" });
    fireEvent.click(submit);
    fireEvent.click(submit);
    await waitFor(() => expect(posts()).toHaveLength(1));
    release();
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(posts()).toHaveLength(1);
    expect(posts()[0]!.body).toEqual({ project_id: "p1", name: NAME });
    expect(within(development()).getByText(NAME)).toBeInTheDocument();
    expect(within(development()).getByRole("button", { name: "Create a branch" })).toBeInTheDocument();
    await waitFor(() => expect(within(development()).getByRole("button", { name: `Copy git command for ${NAME}` })).toHaveFocus());
  });

  it("shows no branch without dbt:cr:read, whatever the answer carries", async () => {
    h.perms = new Set(ALL_PERMS.filter((p) => p !== "dbt:cr:read"));
    await open({ branches: [branch("3-hidden")], viewer: writer() });
    expect(within(development()).queryByText("3-hidden")).not.toBeInTheDocument();
    expect(within(development()).queryByRole("button", { name: /Copy git command/ })).not.toBeInTheDocument();
  });

  it("asks for the project only when there are several", async () => {
    serve(created);
    await open({ viewer: writer([CORE, OPS]) });
    const user = userEvent.setup();
    await user.click(within(development()).getByRole("button", { name: "Create a branch" }));
    const dialog = await screen.findByRole("dialog");
    const submit = within(dialog).getByRole("button", { name: "Create branch" });
    expect(submit).toBeDisabled();
    expect(submit).toHaveAttribute("title", "Choose a dbt project.");
    await user.click(within(dialog).getByRole("combobox", { name: "dbt project" }));
    await user.click(await screen.findByRole("option", { name: "Ops" }));
    await user.click(submit);
    await waitFor(() => expect(posts()).toHaveLength(1));
    expect(posts()[0]!.body).toEqual({ project_id: "p2", name: NAME });
  });

  it("keeps the typed name and puts the server's sentence under the field", async () => {
    serve(() => new ApiError(409, "A branch with this name already exists. Choose another name.", "plan_branch_exists"));
    await open();
    const user = userEvent.setup();
    await user.click(within(development()).getByRole("button", { name: "Create a branch" }));
    const field = within(await screen.findByRole("dialog")).getByLabelText("Branch name");
    await user.clear(field);
    await user.type(field, "taken{Enter}");
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("A branch with this name already exists. Choose another name.");
    expect(field).toHaveValue("taken");
    expect(field).toHaveAttribute("aria-invalid", "true");
    expect(field).toHaveAccessibleDescription(/already exists/);
  });

  it("leaves an emptied name to the server", async () => {
    serve(created);
    await open();
    const user = userEvent.setup();
    await user.click(within(development()).getByRole("button", { name: "Create a branch" }));
    await user.clear(within(await screen.findByRole("dialog")).getByLabelText("Branch name"));
    await user.click(screen.getByRole("button", { name: "Create branch" }));
    await waitFor(() => expect(posts()).toHaveLength(1));
    expect(posts()[0]!.body).toEqual({ project_id: "p1" });
  });

  it("gives focus back to Create a branch on Escape", async () => {
    await open();
    const user = userEvent.setup();
    const trigger = within(development()).getByRole("button", { name: "Create a branch" });
    await user.click(trigger);
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(trigger).toHaveFocus());
  });

  it("keeps Create a branch beside a branch and gives it the focus back on Escape", async () => {
    await open({ branches: [branch("one")] });
    const user = userEvent.setup();
    const trigger = within(development()).getByRole("button", { name: "Create a branch" });
    await user.click(trigger);
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(trigger).toHaveFocus());
  });

  it("removes a branch from the issue and says it stays on GitHub", async () => {
    let sent: unknown;
    h.reply = (method, path, body) => {
      if (method === "DELETE" && path === PATH) {
        sent = body;
        current = { ...current, branches: [] };
        return new Response(null, { status: 204 });
      }
      return defaults(method, path, body);
    };
    await open({ branches: [branch("one")] });
    const user = userEvent.setup();
    expect(within(development()).getByText("Removing a branch from this issue keeps it on GitHub.")).toBeInTheDocument();
    const remove = within(development()).getByRole("button", { name: "Remove one from this issue" });
    expect(remove).toHaveAttribute("title", "Remove from this issue");
    await user.click(remove);
    await waitFor(() => expect(within(development()).queryByText("one")).not.toBeInTheDocument());
    expect(sent).toEqual({ project_id: "p1", name: "one" });
    await waitFor(() => expect(within(development()).getByRole("button", { name: "Create a branch" })).toHaveFocus());
  });

  it("says why a branch could not be removed", async () => {
    h.reply = (method, path, body) =>
      method === "DELETE" && path === PATH
        ? new ApiError(429, "Too many writes. Try again in a minute.", "rate_limited")
        : defaults(method, path, body);
    await open({ branches: [branch("one")] });
    const user = userEvent.setup();
    await user.click(within(development()).getByRole("button", { name: "Remove one from this issue" }));
    expect(await within(development()).findByRole("alert")).toHaveTextContent(/Too many writes|Could not remove/);
    expect(within(development()).getByText("one")).toBeInTheDocument();
  });

  it("offers no removal to a person who may not create branches", async () => {
    await open({
      branches: [branch("one")],
      viewer: { ...writer(), can_create_branch: false, branch_projects: null, branch_name: null },
    });
    expect(within(development()).queryByRole("button", { name: /Remove one/ })).not.toBeInTheDocument();
    expect(within(development()).queryByText(/keeps it on GitHub/)).not.toBeInTheDocument();
  });

  it("copies the git command and links to the Studio only when the server gives a link", async () => {
    await open({ branches: [branch("one"), branch("two", "/pipelines/acme/studio/p1")] });
    const user = userEvent.setup();
    await user.click(within(development()).getByRole("button", { name: "Copy git command for one" }));
    expect(await navigator.clipboard.readText()).toBe("git fetch && git switch one");
    const links = within(development()).getAllByRole("link", { name: /Open in Studio/ });
    expect(links).toHaveLength(1);
    expect(links[0]).toHaveAttribute("href", "/pipelines/acme/studio/p1");
  });

  it("shows the command to select when it cannot be copied", async () => {
    await open({ branches: [branch("one")] });
    const user = userEvent.setup();
    vi.spyOn(navigator.clipboard, "writeText").mockRejectedValue(new Error("denied"));
    await user.click(within(development()).getByRole("button", { name: "Copy git command for one" }));
    expect(await within(development()).findByText("git fetch && git switch one")).toBeInTheDocument();
    expect(within(development()).getByRole("alert")).toHaveTextContent("Could not copy. Select the command instead.");
  });

  it("opens the pull request dialog with this branch and Closes EG-3", async () => {
    let sent: unknown;
    h.reply = (method, path, body) => {
      if (method === "POST" && path === "/ws/acme/dbt/projects/p1/change-requests") {
        sent = body;
        return new Response(JSON.stringify(changeRequest({ id: "cr-70", number: 70, title: "one" })), { status: 201 });
      }
      return defaults(method, path, body);
    };
    await open({ branches: [branch("one")] });
    const user = userEvent.setup();
    await user.click(await within(development()).findByRole("button", { name: "Create pull request" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("one");
    expect(within(dialog).getByLabelText("Description (optional)")).toHaveValue("Closes EG-3");
    await user.click(within(dialog).getByRole("button", { name: "Create pull request" }));
    await waitFor(() => expect(sent).toMatchObject({ branch: "one", base: "main", description: "Closes EG-3" }));
  });

  it("offers no pull request without the right to open one", async () => {
    h.perms = new Set(ALL_PERMS.filter((p) => p !== "dbt:cr:create"));
    await open({ branches: [branch("one")] });
    await waitFor(() => expect(h.calls.some((c) => c.path === "/ws/acme/dbt/projects")).toBe(true));
    expect(within(development()).queryByRole("button", { name: "Create pull request" })).not.toBeInTheDocument();
  });

  it("without a GitHub connection has no button and says why", async () => {
    await open({ viewer: { ...writer([]), can_link: false } });
    expect(within(development()).queryByRole("button", { name: "Create a branch" })).not.toBeInTheDocument();
    expect(
      within(development()).getByText(
        "No dbt project here has a GitHub connection, so no branch can be created and no pull request can be linked.",
      ),
    ).toBeInTheDocument();
  });

  it("offers no branch to someone the server does not let create one, nor beside a linked pull request", async () => {
    await open({ viewer: { ...writer(), can_create_branch: false, branch_projects: null, branch_name: null } });
    expect(within(development()).queryByRole("button", { name: "Create a branch" })).not.toBeInTheDocument();
    cleanup();
    await open({ pull_requests: [PR_50], pull_requests_count: 1 });
    expect(within(development()).queryByRole("button", { name: "Create a branch" })).not.toBeInTheDocument();
  });
});

describe("Issue page states and keys", () => {
  it("read-only has no controls", async () => {
    h.perms = new Set(["dbt:read", "dbt:plan:read"]);
    resetServer({ viewer: { can_edit: false, can_delete: false, can_link: false, can_create_branch: false, branch_projects: null, branch_name: null } });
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
      "Create sub-issue",
      "Add existing issue",
      "Comment",
      "Close issue",
      "Reopen issue",
      "More actions",
    ]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
    expect(screen.queryByRole("button", { name: /Remove EG-/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Todo/ })).not.toBeInTheDocument();
  });

  it("a passing 503 at issue load shows the server's message and Retry, not the unavailable page", async () => {
    const user = userEvent.setup();
    let busy = true;
    h.reply = (method, path, body) => {
      if (method === "GET" && path === "/ws/acme/dbt/plan/issues/3") {
        if (busy) return new ApiError(503, "The server is busy.", "service_unavailable");
        return current;
      }
      return defaults(method, path, body);
    };
    renderPage();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("The server is busy.");
    expect(screen.queryByRole("heading", { name: "Issues aren't available yet" })).not.toBeInTheDocument();
    busy = false;
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("heading", { level: 1 })).toHaveTextContent("Book refunds");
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

describe("mentions", () => {
  const ID = PERSON.minh.id;
  const commentArea = () => screen.getByLabelText("Comment") as HTMLTextAreaElement;
  const answers = (description: string, mentions = [PERSON.minh]) => {
    h.reply = (method, path, body) => {
      const { pathname } = new URL(path, "http://x");
      if (method === "GET" && pathname === "/ws/acme/dbt/plan/people") return { people: [PERSON.minh] };
      if (method === "GET" && pathname === "/ws/acme/dbt/plan/issues/3") return { ...current, description, mentions };
      return defaults(method, path, body);
    };
  };

  it("marks the issue as read when it opens", async () => {
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await waitFor(() => expect(h.reads).toEqual(["/ws/acme/dbt/plan/issues/3/read"]));
  });

  it("offers people after @, shows the name in the box and sends the mark", async () => {
    const user = userEvent.setup();
    answers("Plain");
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(commentArea(), "ping @mi");
    await user.click(await screen.findByRole("option", { name: "minh" }));
    expect(commentArea()).toHaveValue("ping @minh ");
    const key = Object.keys(sessionStorage).find((k) => k.endsWith(":acme:3:comment"))!;
    expect(sessionStorage.getItem(key)).toBe(`ping @[${ID}] `);
    await user.click(screen.getByRole("button", { name: "Comment" }));
    await waitFor(() => expect(h.calls.find((c) => c.method === "POST")?.body).toEqual({ body_md: `ping @[${ID}]` }));
  });

  it("restores a kept comment draft with the name", async () => {
    const user = userEvent.setup();
    answers("Plain");
    const first = renderPage();
    await screen.findByRole("heading", { level: 1 });
    await user.type(commentArea(), "@mi");
    await user.click(await screen.findByRole("option", { name: "minh" }));
    first.unmount();
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    await waitFor(() => expect(commentArea()).toHaveValue("@minh "));
  });

  it("edits a description with names and leaves a mark in code as written", async () => {
    const user = userEvent.setup();
    const stored = `ask @[${ID}], not \`@[${PERSON.ha.id}]\``;
    answers(stored);
    renderPage();
    await screen.findByRole("heading", { level: 1 });
    expect(await screen.findByText("@minh")).toHaveAttribute("data-mention", ID);
    await user.click(screen.getByRole("button", { name: "Edit description" }));
    expect(screen.getByLabelText("Description")).toHaveValue(`ask @minh, not \`@[${PERSON.ha.id}]\``);
    await user.type(screen.getByLabelText("Description"), "!");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(patchCalls()[0]?.body).toMatchObject({ description: `${stored}!` }));
  });
});
