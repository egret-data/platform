import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Link, MemoryRouter, Route, Routes } from "react-router-dom";
import { focusManager, QueryClient, QueryClientProvider, useQueryClient } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type {
  DbtPlanningBoard,
  DbtPlanningIssue,
  DbtPlanningIssueDetail,
  DbtPlanningStatus,
  DbtPlanningUpdateIssue,
} from "@/api/generated/model";
import BoardPage from "../BoardPage";
import { BOARD, ISSUES, PERSON, ago, issue, issueDetail } from "./planData";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  calls: [] as { method: string; path: string; body: unknown; signal?: AbortSignal }[],
  reply: (_method: string, _path: string, _body: unknown, _signal?: AbortSignal): unknown => undefined,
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
    const signal = init?.signal ?? undefined;
    h.calls.push({ method, path, body, signal });
    const r = h.reply(method, path, body, signal);
    if (r instanceof Error) throw r;
    return await r;
  }),
}));

const clone = <T,>(value: T): T => JSON.parse(JSON.stringify(value)) as T;

const STATUSES: DbtPlanningStatus[] = ["todo", "in_progress", "in_review", "done"];

let boardData: DbtPlanningBoard;

function eg(n: number, over: Partial<DbtPlanningIssue> = {}): DbtPlanningIssue {
  const found = ISSUES.find((i) => i.number === n);
  if (!found) throw new Error(`no fixture issue ${n}`);
  return { ...clone(found), ...over };
}

function boardWith(columns: Partial<Record<DbtPlanningStatus, { total?: number; items: DbtPlanningIssue[] }>>): DbtPlanningBoard {
  return {
    name: "Data platform",
    columns: STATUSES.map((status) => {
      const column = columns[status];
      const items = column?.items ?? [];
      return { status, total: column?.total ?? items.length, items };
    }),
  };
}

function moveInBoard(number: number, body: DbtPlanningUpdateIssue): DbtPlanningIssueDetail {
  const nextStatus = (body.status ?? undefined) as DbtPlanningStatus | undefined;
  let moved: DbtPlanningIssue | undefined;
  for (const column of boardData.columns) {
    const index = column.items.findIndex((i) => i.number === number);
    if (index === -1) continue;
    moved = column.items[index]!;
    if (nextStatus && nextStatus !== column.status) {
      column.items.splice(index, 1);
      column.total = Math.max(0, column.total - 1);
    }
  }
  if (!moved) throw new Error(`issue ${number} is not on the board`);
  moved = {
    ...moved,
    ...(nextStatus ? { status: nextStatus } : {}),
    ...(nextStatus === "done"
      ? { state: "closed" as const, close_reason: "completed" as const, closed_at: ago(0), closed_by: PERSON.lan }
      : nextStatus
        ? { state: "open" as const, close_reason: null, closed_at: null, closed_by: null }
        : {}),
    updated_at: ago(0),
  };
  if (nextStatus) {
    const target = boardData.columns.find((c) => c.status === nextStatus)!;
    target.items.unshift(moved);
    target.total += 1;
    if (target.items.length > 50) target.items.splice(50);
  }
  return issueDetail({ ...moved, parent: null, description: "", text_version: 1 });
}

function createInBoard(title: string, status: DbtPlanningStatus): DbtPlanningIssueDetail {
  const max = Math.max(0, ...boardData.columns.flatMap((c) => c.items.map((i) => i.number)));
  const number = max + 1;
  const created = issue({
    number,
    key: `EG-${number}`,
    title,
    status,
    state: status === "done" ? "closed" : "open",
    close_reason: status === "done" ? "completed" : null,
    closed_by: status === "done" ? PERSON.lan : null,
    closed_at: status === "done" ? ago(0) : null,
    author: PERSON.lan,
    created_at: ago(0),
    updated_at: ago(0),
  });
  const column = boardData.columns.find((c) => c.status === status)!;
  column.items.unshift(created);
  column.total += 1;
  if (column.items.length > 50) column.items.splice(50);
  return issueDetail({ ...created, parent: null, description: "", text_version: 1 });
}

function defaults(method: string, path: string, body: unknown): unknown {
  const p = new URL(path, "http://x").pathname;
  if (method === "GET" && p === "/ws/acme/dbt/plan/board") {
    return clone(boardData);
  }
  if (method === "PATCH" && p === "/ws/acme/dbt/plan/board") {
    const input = (body ?? {}) as { name: string | null };
    boardData.name = input.name === null ? "Acme" : input.name ?? boardData.name;
    return { name: boardData.name };
  }
  const one = /^\/ws\/acme\/dbt\/plan\/issues\/(\d+)$/.exec(p);
  if (one && method === "PATCH") return moveInBoard(Number(one[1]), (body ?? {}) as DbtPlanningUpdateIssue);
  if (method === "POST" && p === "/ws/acme/dbt/plan/issues") {
    const input = (body ?? {}) as { title: string; status?: DbtPlanningStatus };
    return createInBoard(input.title, input.status ?? "todo");
  }
  if (method === "GET" && p === "/ws/acme/dbt/plan/labels") return { items: [] };
  if (method === "GET" && p === "/ws/acme/dbt/plan/milestones") return { items: [], open: 0, closed: 0 };
  return new ApiError(404, "not found", "not_found");
}

function Probe() {
  const qc = useQueryClient();
  return (
    <button type="button" onClick={() => void qc.invalidateQueries({ queryKey: ["planning", "acme", "board"] })}>
      Refetch board
    </button>
  );
}

function renderBoard(probe = false) {
  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false, gcTime: 0, staleTime: 0, refetchOnWindowFocus: false },
      mutations: { retry: false },
    },
  });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/pipelines/acme/board"]}>
        <Routes>
          <Route
            path="/pipelines/:workspace/board"
            element={
              <>
                <BoardPage />
                {probe ? <Probe /> : null}
              </>
            }
          />
          <Route path="/pipelines/:workspace/issues" element={<p>Issues list</p>} />
          <Route path="/pipelines/:workspace/issues/:key" element={<p>An issue</p>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const column = (name: string) => {
  const el = document.querySelector(`[data-name="column ${name}"]`);
  expect(el, name).not.toBeNull();
  return el as HTMLElement;
};
const card = (key: string) => {
  const el = document.querySelector(`[data-name="card ${key}"]`);
  expect(el, key).not.toBeNull();
  return el as HTMLElement;
};
const patchCalls = () => h.calls.filter((c) => c.method === "PATCH" && /\/dbt\/plan\/issues\/\d+$/.test(c.path));
const boardCalls = () => h.calls.filter((c) => c.method === "GET" && /\/dbt\/plan\/board/.test(c.path));

beforeEach(() => {
  h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
  h.calls = [];
  boardData = clone(BOARD);
  h.reply = (method, path, body) => defaults(method, path, body);
});

describe("Board", () => {
  it("four labelled lists, counts, server order, empty lists stay, Show all 73 to the list", async () => {
    const todo = [eg(4), eg(10)];
    boardData = boardWith({
      todo: { total: 73, items: todo },
      in_progress: { items: [] },
      in_review: { items: [] },
      done: { items: [eg(7), eg(8)] },
    });
    renderBoard();
    expect(await screen.findByRole("heading", { level: 1, name: "Data platform" })).toBeInTheDocument();
    const todoCol = column("Todo");
    expect(within(todoCol).getByRole("heading", { name: /Todo/ })).toBeInTheDocument();
    expect(within(todoCol).getByText("73")).toBeInTheDocument();
    const cards = within(todoCol).getAllByRole("link", { name: /Load exchange rates|Rebuild the last 90 days/ });
    expect(cards.map((a) => a.textContent)).toEqual(["Load exchange rates every day", "Rebuild the last 90 days once"]);
    expect(within(todoCol).getByRole("link", { name: "Show all 73" })).toHaveAttribute(
      "href",
      `/pipelines/acme/issues?q=${encodeURIComponent("status:todo")}`,
    );
    const inProgress = column("In progress");
    expect(within(inProgress).getByText("0")).toBeInTheDocument();
    expect(within(inProgress).queryByRole("link")).not.toBeInTheDocument();
    const doneCol = column("Done");
    expect(within(doneCol).getByText("2")).toBeInTheDocument();
    expect(within(doneCol).queryByRole("link", { name: /Show all/ })).not.toBeInTheDocument();
    expect(card("EG-7").querySelector('[role="img"]')?.getAttribute("aria-label")).toBe("Closed");
    expect(card("EG-4").querySelector('[role="img"]')?.getAttribute("aria-label")).toBe("Open");
    expect(within(card("EG-4")).getByText("airflow")).toBeInTheDocument();
    expect(within(card("EG-4")).getByText("Task")).toBeInTheDocument();
    expect(todoCol).toBeVisible();
  });

  it("the card itself is draggable, the move menu sits in its first row beside people, and In review is blue", async () => {
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    const box = screen.getByRole("textbox", { name: "Search" });
    expect(box).toHaveAttribute("placeholder", "Filter by keyword or by field");
    const c = card("EG-4");
    expect(within(c).queryByRole("button", { name: /^Drag / })).not.toBeInTheDocument();
    expect(c.tabIndex).toBe(0);
    expect(c).toHaveAttribute("aria-roledescription", "draggable");
    const head = c.querySelector("[data-card-head]") as HTMLElement | null;
    expect(head).not.toBeNull();
    expect(within(head!).getByRole("button", { name: "Move EG-4" })).toBeInTheDocument();
    const dot = column("In review").querySelector("h2 svg");
    expect(dot?.getAttribute("class")).toContain("text-issue-review");
  });

  it("the board is never called a dbt project; rename and reset", async () => {
    const user = userEvent.setup();
    renderBoard();
    expect(await screen.findByRole("heading", { level: 1, name: "Data platform" })).toBeInTheDocument();
    expect(screen.queryByText(/dbt project/i)).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Rename board" }));
    const input = screen.getByRole("textbox", { name: "Board name" });
    expect(input).toHaveValue("Data platform");
    await user.clear(input);
    await user.type(input, "Roadmap");
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(
        h.calls.some((c) => c.method === "PATCH" && c.path === "/ws/acme/dbt/plan/board"),
      ).toBe(true),
    );
    expect(h.calls.find((c) => c.method === "PATCH" && c.path === "/ws/acme/dbt/plan/board")!.body).toEqual({
      name: "Roadmap",
    });
    expect(await screen.findByRole("heading", { level: 1, name: "Roadmap" })).toBeInTheDocument();
    expect(screen.queryByText(/dbt project/i)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Rename board" }));
    const again = screen.getByRole("textbox", { name: "Board name" });
    await user.clear(again);
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(
        h.calls.filter((c) => c.method === "PATCH" && c.path === "/ws/acme/dbt/plan/board"),
      ).toHaveLength(2),
    );
    expect(h.calls.filter((c) => c.method === "PATCH" && c.path === "/ws/acme/dbt/plan/board")[1]!.body).toEqual({
      name: null,
    });
    expect(await screen.findByRole("heading", { level: 1, name: "Acme" })).toBeInTheDocument();
  });

  it("filter uses the same search box and parser as the list; a bad search keeps the board", async () => {
    const user = userEvent.setup();
    boardData = boardWith({ todo: { items: [eg(4)] } });
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    const box = screen.getByRole("textbox", { name: "Search" });
    h.reply = (method, path, body) => {
      const url = new URL(path, "http://x");
      if (method === "GET" && url.pathname === "/ws/acme/dbt/plan/board" && url.searchParams.get("q") === "is:banana") {
        return new ApiError(400, "Unknown search term", "plan_search_invalid", {
          error: "Unknown search term",
          code: "plan_search_invalid",
          details: { term: "is:banana" },
        });
      }
      return defaults(method, path, body);
    };
    await user.type(box, "is:banana");
    await user.keyboard("{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent('"is:banana" is not a valid search filter');
    expect(within(column("Todo")).getByText("Load exchange rates every day")).toBeInTheDocument();
    await user.clear(box);
    await user.type(box, "label:airflow");
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(boardCalls().some((c) => new URL(c.path, "http://x").searchParams.get("q") === "label:airflow")).toBe(true),
    );
  });

  it("move by menu: at once on screen, focus stays on the card, live region says EG-9 moved to In review", async () => {
    const user = userEvent.setup();
    boardData = boardWith({
      todo: { items: [eg(9, { status: "todo", state: "open", close_reason: null })] },
      in_review: { items: [] },
    });
    let releasePatch: () => void = () => undefined;
    const patchDone = new Promise<void>((resolve) => {
      releasePatch = resolve;
    });
    h.reply = async (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "PATCH" && p === "/ws/acme/dbt/plan/issues/9") {
        await patchDone;
        return moveInBoard(9, (body ?? {}) as DbtPlanningUpdateIssue);
      }
      return defaults(method, path, body);
    };
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    await user.click(screen.getByRole("button", { name: "Move EG-9" }));
    await user.click(await screen.findByRole("menuitem", { name: "In review" }));
    expect(within(column("In review")).getByText("Change fct_revenue")).toBeInTheDocument();
    expect(within(column("Todo")).queryByText("Change fct_revenue")).not.toBeInTheDocument();
    expect(within(column("In review")).getByText("1")).toBeInTheDocument();
    expect(within(column("Todo")).getByText("0")).toBeInTheDocument();
    expect(screen.getByText("EG-9 moved to In review")).toBeInTheDocument();
    await waitFor(() => expect(card("EG-9").contains(document.activeElement)).toBe(true));
    expect(patchCalls()).toHaveLength(1);
    expect(patchCalls()[0]!.body).toEqual({ status: "in_review" });
    await act(async () => {
      releasePatch();
    });
    await waitFor(() => expect(within(column("In review")).getByText("Change fct_revenue")).toBeInTheDocument());
    expect(patchCalls()[0]!.body).toEqual({ status: "in_review" });
  });

  it("its own column sends nothing; moving to Done closes and moving out reopens", async () => {
    const user = userEvent.setup();
    boardData = boardWith({ todo: { items: [eg(4)] }, done: { items: [] } });
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    await user.click(screen.getByRole("button", { name: "Move EG-4" }));
    await user.click(await screen.findByRole("menuitem", { name: "Todo" }));
    expect(patchCalls()).toHaveLength(0);
    expect(within(column("Todo")).getByText("Load exchange rates every day")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Move EG-4" }));
    await user.click(await screen.findByRole("menuitem", { name: "Done" }));
    expect(within(column("Done")).getByText("Load exchange rates every day")).toBeInTheDocument();
    expect(card("EG-4").querySelector('[role="img"]')?.getAttribute("aria-label")).toBe("Closed");
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toEqual({ status: "done", close_reason: "completed" });

    await user.click(screen.getByRole("button", { name: "Move EG-4" }));
    await user.click(await screen.findByRole("menuitem", { name: "Todo" }));
    await waitFor(() => expect(patchCalls()).toHaveLength(2));
    expect(patchCalls()[1]!.body).toEqual({ status: "todo" });
    expect(within(column("Todo")).getByText("Load exchange rates every day")).toBeInTheDocument();
    expect(card("EG-4").querySelector('[role="img"]')?.getAttribute("aria-label")).toBe("Open");
  });

  it("a refused move puts the card back, keeps focus and says why", async () => {
    const user = userEvent.setup();
    boardData = boardWith({ todo: { items: [eg(4)] }, in_review: { items: [] } });
    let holdRefresh = false;
    let releaseRefresh: () => void = () => undefined;
    const refreshGate = new Promise<void>((resolve) => {
      releaseRefresh = resolve;
    });
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "PATCH" && p === "/ws/acme/dbt/plan/issues/4") {
        return new ApiError(503, "The board is offline. Try again.", "unavailable", {
          error: "The board is offline. Try again.",
          code: "unavailable",
        });
      }
      if (method === "GET" && p === "/ws/acme/dbt/plan/board" && holdRefresh) {
        return refreshGate.then(() => clone(boardData));
      }
      return defaults(method, path, body);
    };
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    holdRefresh = true;
    await user.click(screen.getByRole("button", { name: "Move EG-4" }));
    await user.click(await screen.findByRole("menuitem", { name: "In review" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The board is offline. Try again.");
    expect(within(column("Todo")).getByText("Load exchange rates every day")).toBeInTheDocument();
    expect(within(column("In review")).queryByText("Load exchange rates every day")).not.toBeInTheDocument();
    await waitFor(() => expect(card("EG-4").contains(document.activeElement)).toBe(true));
    await act(async () => {
      releaseRefresh();
    });
    await waitFor(() => expect(within(column("Todo")).getByText("Load exchange rates every day")).toBeInTheDocument());
  });

  it("two quick moves of one card end in the last place", async () => {
    const user = userEvent.setup();
    boardData = boardWith({
      todo: { items: [eg(9, { status: "todo", state: "open", close_reason: null })] },
      in_progress: { items: [] },
      in_review: { items: [] },
    });
    let releaseFirst: () => void = () => undefined;
    const firstDone = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    h.reply = async (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "PATCH" && p === "/ws/acme/dbt/plan/issues/9") {
        const input = body as DbtPlanningUpdateIssue;
        if (input.status === "in_progress") await firstDone;
        return moveInBoard(9, input);
      }
      return defaults(method, path, body);
    };
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    await user.click(screen.getByRole("button", { name: "Move EG-9" }));
    await user.click(await screen.findByRole("menuitem", { name: "In progress" }));
    await user.click(screen.getByRole("button", { name: "Move EG-9" }));
    await user.click(await screen.findByRole("menuitem", { name: "In review" }));
    expect(within(column("In review")).getByText("Change fct_revenue")).toBeInTheDocument();
    expect(screen.getByText("EG-9 moved to In review")).toBeInTheDocument();
    await waitFor(() => expect(patchCalls()).toHaveLength(1));
    expect(patchCalls()[0]!.body).toEqual({ status: "in_progress" });
    await act(async () => {
      releaseFirst();
    });
    await waitFor(() => expect(patchCalls()).toHaveLength(2));
    expect(patchCalls()[1]!.body).toEqual({ status: "in_review" });
    await waitFor(() => expect(within(column("In review")).getByText("Change fct_revenue")).toBeInTheDocument());
    expect(within(column("In progress")).queryByText("Change fct_revenue")).not.toBeInTheDocument();
  });

  it("add item in each column; Done creates a closed issue; focus stays; an error keeps the text", async () => {
    const user = userEvent.setup();
    boardData = boardWith({
      todo: { items: [eg(4)] },
      in_progress: { items: [eg(6)] },
      in_review: { items: [eg(9)] },
      done: { items: [eg(7)] },
    });
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    const todoInput = screen.getByRole("textbox", { name: "Add item to Todo" });
    await user.type(todoInput, "New todo");
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(h.calls.some((c) => c.method === "POST" && c.path === "/ws/acme/dbt/plan/issues")).toBe(true),
    );
    expect(h.calls.find((c) => c.method === "POST")!.body).toEqual({ title: "New todo", status: "todo" });
    await waitFor(() => expect(todoInput).toHaveValue(""));
    expect(document.activeElement).toBe(todoInput);
    expect(await within(column("Todo")).findByText("New todo")).toBeInTheDocument();

    const doneInput = screen.getByRole("textbox", { name: "Add item to Done" });
    await user.type(doneInput, "Finished thing");
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(h.calls.filter((c) => c.method === "POST" && c.path === "/ws/acme/dbt/plan/issues")).toHaveLength(2),
    );
    expect(h.calls.filter((c) => c.method === "POST")[1]!.body).toEqual({ title: "Finished thing", status: "done" });
    const added = await within(column("Done")).findByText("Finished thing");
    expect(added.closest('[data-name^="card "]')?.querySelector('[role="img"]')?.getAttribute("aria-label")).toBe(
      "Closed",
    );

    let fail = true;
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "POST" && p === "/ws/acme/dbt/plan/issues" && fail) {
        fail = false;
        return new ApiError(429, "Too many issues. Try again in a minute.", "rate_limited", {
          error: "Too many issues. Try again in a minute.",
          code: "rate_limited",
        });
      }
      return defaults(method, path, body);
    };
    const reviewInput = screen.getByRole("textbox", { name: "Add item to In review" });
    await user.type(reviewInput, "Keep me");
    await user.keyboard("{Enter}");
    expect(await within(column("In review")).findByRole("alert")).toHaveTextContent(
      "Too many issues. Try again in a minute.",
    );
    expect(reviewInput).toHaveValue("Keep me");
    expect(document.activeElement).toBe(reviewInput);
  });

  it("overrides, pending moves and the open rename form are keyed by workspace", async () => {
    const user = userEvent.setup();
    const acmeBoard = boardWith({
      todo: { items: [eg(9, { status: "todo", state: "open", close_reason: null })] },
      in_progress: { items: [] },
      in_review: { items: [] },
      done: { items: [] },
    });
    const otherIssue = eg(9, { key: "OT-9", title: "Other workspace issue", status: "todo", state: "open", close_reason: null });
    const otherBoard: DbtPlanningBoard = {
      name: "Other board",
      columns: STATUSES.map((status) => ({
        status,
        total: status === "todo" ? 1 : 0,
        items: status === "todo" ? [otherIssue] : [],
      })),
    };
    let releasePatch: () => void = () => undefined;
    const patchDone = new Promise<void>((resolve) => {
      releasePatch = resolve;
    });
    h.reply = async (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (p.startsWith("/ws/other/dbt/plan/board")) return clone(otherBoard);
      if (p === "/ws/other/dbt/plan/labels") return { items: [] };
      if (p === "/ws/other/dbt/plan/milestones") return { items: [], open: 0, closed: 0 };
      if (method === "PATCH" && p === "/ws/acme/dbt/plan/issues/9") {
        await patchDone;
        return moveInBoard(9, (body ?? {}) as DbtPlanningUpdateIssue);
      }
      if (p === "/ws/acme/dbt/plan/board") return clone(acmeBoard);
      return defaults(method, path, body);
    };
    const client = new QueryClient({
      defaultOptions: {
        queries: { retry: false, gcTime: 0, staleTime: 0, refetchOnWindowFocus: false },
        mutations: { retry: false },
      },
    });
    render(
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={["/pipelines/acme/board"]}>
          <Routes>
            <Route
              path="/pipelines/:workspace/board"
              element={
                <>
                  <BoardPage />
                  <Link to="/pipelines/other/board">Other workspace</Link>
                  <Link to="/pipelines/acme/board">Acme workspace</Link>
                </>
              }
            />
          </Routes>
        </MemoryRouter>
      </QueryClientProvider>,
    );
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    await user.click(screen.getByRole("button", { name: "Rename board" }));
    await user.clear(screen.getByRole("textbox", { name: "Board name" }));
    await user.type(screen.getByRole("textbox", { name: "Board name" }), "Draft name");
    await user.click(screen.getByRole("button", { name: "Move EG-9" }));
    await user.click(await screen.findByRole("menuitem", { name: "In review" }));
    expect(within(column("In review")).getByText("Change fct_revenue")).toBeInTheDocument();
    expect(document.querySelector('[data-name="card EG-9"]')).not.toBeNull();

    await user.click(screen.getByRole("link", { name: "Other workspace" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Other board" })).toBeInTheDocument();
    const otherTodo = column("Todo");
    expect(within(otherTodo).getByText("Other workspace issue")).toBeInTheDocument();
    expect(within(column("In review")).queryByText("Other workspace issue")).not.toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Board name" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("link", { name: "Acme workspace" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Data platform" })).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Board name" })).toHaveValue("Draft name");
    releasePatch();
  });

  it("read only: no move menu, no Add item and no rename", async () => {
    h.perms = new Set(["dbt:read", "dbt:plan:read"]);
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    expect(card("EG-4")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Drag / })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Move / })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Rename board" })).not.toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: /^Add item to / })).not.toBeInTheDocument();
    expect(h.calls.filter((c) => c.method !== "GET")).toHaveLength(0);
  });

  it("no read permission, 501 and 503 as on the list", async () => {
    h.perms = new Set(["dbt:read"]);
    const first = renderBoard();
    expect(
      await screen.findByText("You need the dbt:plan:read permission to read issues in this workspace."),
    ).toBeInTheDocument();
    expect(boardCalls()).toHaveLength(0);
    first.unmount();

    h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "GET" && p === "/ws/acme/dbt/plan/board") {
        return new ApiError(501, "not implemented", "not_implemented", { error: "not implemented", code: "not_implemented" });
      }
      return defaults(method, path, body);
    };
    const second = renderBoard();
    expect(await screen.findByRole("heading", { name: "Projects aren't available yet" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Open Pipelines" })).toHaveAttribute("href", "/pipelines/acme");
    second.unmount();

    let fail = true;
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "GET" && p === "/ws/acme/dbt/plan/board" && fail) {
        return new ApiError(503, "The board is restarting.", "unavailable", {
          error: "The board is restarting.",
          code: "unavailable",
        });
      }
      return defaults(method, path, body);
    };
    renderBoard();
    expect(await screen.findByRole("alert")).toHaveTextContent("The board is restarting.");
    fail = false;
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await within(column("Todo")).findByText("Rebuild the last 90 days once")).toBeInTheDocument();
  });

  it("cancels a running refresh on move and a refresh while the move is in flight is not lost", async () => {
    const user = userEvent.setup();
    boardData = boardWith({
      todo: { items: [eg(9, { status: "todo", state: "open", close_reason: null })] },
      in_review: { items: [] },
    });
    const pendingGets: { resolve: (board: DbtPlanningBoard) => void; signal?: AbortSignal }[] = [];
    let holdGet = false;
    let releasePatch: () => void = () => undefined;
    const patchDone = new Promise<void>((resolve) => {
      releasePatch = resolve;
    });
    h.reply = async (method, path, body, signal) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "GET" && p === "/ws/acme/dbt/plan/board" && holdGet) {
        return new Promise((resolve) => pendingGets.push({ resolve: resolve as (b: DbtPlanningBoard) => void, signal }));
      }
      if (method === "PATCH" && p === "/ws/acme/dbt/plan/issues/9") {
        await patchDone;
        return moveInBoard(9, (body ?? {}) as DbtPlanningUpdateIssue);
      }
      return defaults(method, path, body);
    };
    renderBoard(true);
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    holdGet = true;
    await user.click(screen.getByRole("button", { name: "Refetch board" }));
    await waitFor(() => expect(pendingGets).toHaveLength(1));
    await user.click(screen.getByRole("button", { name: "Move EG-9" }));
    await user.click(await screen.findByRole("menuitem", { name: "In review" }));
    await waitFor(() => expect(pendingGets[0]!.signal?.aborted).toBe(true));
    // A refresh that began before the move resolves with the old board and changes nothing.
    await act(async () => {
      pendingGets[0]!.resolve(clone(boardWith({ todo: { items: [eg(9, { status: "todo" })] } })));
    });
    expect(within(column("In review")).getByText("Change fct_revenue")).toBeInTheDocument();
    expect(patchCalls()).toHaveLength(1);
    await act(async () => {
      releasePatch();
    });
    await waitFor(() => expect(boardCalls().length).toBeGreaterThan(1));
    expect(within(column("In review")).getByText("Change fct_revenue")).toBeInTheDocument();
  });

  it("shows 30-second refresh while visible, none while hidden, and refreshes at once on focus", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    boardData = boardWith({ todo: { items: [eg(4)] } });
    renderBoard();
    await screen.findByRole("heading", { level: 1, name: "Data platform" });
    await waitFor(() => expect(boardCalls()).toHaveLength(1));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    await waitFor(() => expect(boardCalls().length).toBeGreaterThanOrEqual(2));
    const afterTick = boardCalls().length;

    const spy = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(90_000);
    });
    expect(boardCalls().length).toBe(afterTick);
    spy.mockRestore();
    act(() => {
      focusManager.setFocused(false);
      focusManager.setFocused(true);
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(boardCalls().length).toBeGreaterThan(afterTick);
    focusManager.setFocused(undefined);
    vi.useRealTimers();
  });
});
