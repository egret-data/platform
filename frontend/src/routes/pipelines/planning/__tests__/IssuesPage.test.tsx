import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation, useNavigate, useParams } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import IssuesPage from "../IssuesPage";
import {
  ISSUES,
  LABELS,
  MILESTONES,
  PERSON,
  ago,
  issue,
  issueDetail,
  issuePage,
  milestoneList,
  pullRef,
  person,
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

vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
    const method = (init?.method ?? "GET").toUpperCase();
    const raw = init?.body;
    const body = typeof raw === "string" ? JSON.parse(raw) : undefined;
    h.calls.push({ method, path, body });
    const r = h.reply(method, path, body);
    if (r instanceof Error) throw r;
    return (await r) as unknown;
  }),
}));

function LocationProbe() {
  const loc = useLocation();
  const navigate = useNavigate();
  return (
    <div>
      <output data-testid="loc">{`${loc.pathname}${loc.search}`}</output>
      <button type="button" onClick={() => navigate(-1)}>
        Back
      </button>
    </div>
  );
}

function IssueProbe() {
  const { key } = useParams();
  return (
    <>
      <p>issue {key}</p>
      <LocationProbe />
    </>
  );
}

function renderPage(entry = "/pipelines/acme/issues") {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[entry]}>
        <Routes>
          <Route
            path="/pipelines/:workspace/issues"
            element={
              <>
                <IssuesPage />
                <LocationProbe />
              </>
            }
          />
          <Route path="/pipelines/:workspace/issues/:key" element={<IssueProbe />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const defaults = (method: string, path: string): unknown => {
  const url = new URL(path, "http://x");
  const p = url.pathname;
  if (method === "GET" && p.endsWith("/dbt/plan/issues")) return issuePage(ISSUES, 5, 3);
  if (method === "POST" && p.endsWith("/dbt/plan/issues")) {
    return issueDetail({ number: 11, key: "EG-11", title: "Created issue" });
  }
  if (p.endsWith("/dbt/plan/labels")) return { items: LABELS };
  if (p.endsWith("/dbt/plan/milestones")) return milestoneList(MILESTONES, 2, 0);
  if (p.endsWith("/dbt/plan/people")) return { people: [PERSON.lan, PERSON.minh, PERSON.ha] };
  return new ApiError(404, "not found", "not_found");
};

const qOf = (path: string): string | null => new URL(path, "http://x").searchParams.get("q");
const issueCalls = () => h.calls.filter((c) => c.method === "GET" && c.path.startsWith("/ws/acme/dbt/plan/issues"));
const locQ = () => new URL(screen.getByTestId("loc").textContent ?? "", "http://x").searchParams.get("q");
const searchBox = () => screen.getByRole("textbox", { name: "Search" }) as HTMLInputElement;
const rowOf = (name: string) => {
  const el = document.querySelector(`[data-name="${name}"]`);
  expect(el, name).not.toBeNull();
  return el as HTMLElement;
};

beforeEach(() => {
  h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
  h.calls = [];
  h.reply = defaults;
});

describe("Issues list", () => {
  it("names the stage on the icon of the first linked pull request", async () => {
    const merged = issue({
      number: 14,
      key: "EG-14",
      title: "Shipped",
      pull_requests: [
        pullRef({ number: 45, state: "merged", delivery: "production" }),
        pullRef({ number: 46, state: "merged", delivery: "staging" }),
      ],
      pull_requests_count: 2,
    });
    h.reply = (method, path) =>
      method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")
        ? issuePage([merged], 1, 0)
        : defaults(method, path);
    renderPage();
    await screen.findByRole("link", { name: "Shipped" });
    const link = within(rowOf("issue EG-14")).getByTitle("Linked pull requests");
    // Two stages and one icon for both: the name says neither.
    expect(within(link).getByRole("img", { name: "Merged" })).toBeInTheDocument();
    expect(link).toHaveTextContent(/^2$/);
  });

  it("names the stage on the list icon when every linked pull request shares it", async () => {
    const merged = issue({
      number: 14,
      key: "EG-14",
      title: "Shipped",
      pull_requests: [
        pullRef({ number: 45, state: "merged", delivery: "production" }),
        pullRef({ number: 46, state: "merged", delivery: "production" }),
      ],
      pull_requests_count: 2,
    });
    h.reply = (method, path) =>
      method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")
        ? issuePage([merged], 1, 0)
        : defaults(method, path);
    renderPage();
    await screen.findByRole("link", { name: "Shipped" });
    const link = within(rowOf("issue EG-14")).getByTitle("Linked pull requests");
    expect(within(link).getByRole("img", { name: "Merged, live in production" })).toBeInTheDocument();
  });

  it("lists rows like the mock", async () => {
    const notPlanned = issue({
      number: 12,
      key: "EG-12",
      title: "An old idea",
      status: "done",
      state: "closed",
      close_reason: "not_planned",
      author: PERSON.minh,
      closed_by: PERSON.lan,
      closed_at: ago(1),
      milestone: { id: "m-2027-01", title: "2027-01", due_date: "2027-01-31" },
    });
    const hiddenPrs = issue({
      number: 13,
      key: "EG-13",
      title: "Count without pull request names",
      author: PERSON.lan,
      pull_requests: null,
      pull_requests_count: 2,
      created_at: ago(2),
    });
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) {
        return issuePage([...ISSUES, notPlanned, hiddenPrs], 5, 4);
      }
      return defaults(method, path);
    };
    renderPage();

    expect(await screen.findByRole("heading", { level: 1, name: "Issues" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New issue" })).toBeInTheDocument();
    expect(searchBox().value).toBe("is:open");

    // Open and Closed with counts.
    expect(await screen.findByRole("button", { name: /^Open\s+5$/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Closed\s+4$/ })).toBeInTheDocument();

    // EG-6: state icon, title link, type, labels, second line and milestone.
    const six = rowOf("issue EG-6");
    expect(within(six).getByRole("img", { name: "Open" })).toBeInTheDocument();
    expect(within(six).getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toHaveAttribute(
      "href",
      "/pipelines/acme/issues/EG-6",
    );
    expect(within(six).getByText("Bug")).toBeInTheDocument();
    expect(within(six).getByRole("button", { name: "Filter by label airflow" })).toBeInTheDocument();
    expect(within(six).getByRole("button", { name: "Filter by label urgent" })).toBeInTheDocument();
    expect(six.textContent).toContain("EG-6 · minh opened a day ago · 2027-01");
    expect(within(six).getByRole("img", { name: "ha" })).toBeInTheDocument();

    // Sub-issue ring of EG-1.
    const one = rowOf("issue EG-1");
    expect(within(one).getByTitle("Sub-issues")).toHaveTextContent("1 / 3");
    expect(one.textContent).toContain("EG-1 · minh opened 14 days ago · 2027-01");
    // Sub-issues are in the list too.
    expect(rowOf("issue EG-3")).toBeInTheDocument();

    // EG-3: comments count and two assignees.
    const three = rowOf("issue EG-3");
    expect(within(three).getByText("1 comment")).toBeInTheDocument();
    expect(within(three).getByRole("img", { name: "lan" })).toBeInTheDocument();
    expect(within(three).getByRole("img", { name: "minh" })).toBeInTheDocument();

    // EG-9: linked pull request icon with count.
    const nine = rowOf("issue EG-9");
    const prLink = within(nine).getByTitle("Linked pull requests");
    expect(prLink).toHaveAttribute("href", "/pipelines/acme/changes/p1/50");
    expect(prLink).toHaveTextContent("1");

    // EG-7: closed as completed.
    const seven = rowOf("issue EG-7");
    expect(within(seven).getByRole("img", { name: "Closed" })).toBeInTheDocument();
    expect(seven.textContent).toContain("by lan was closed");
    expect(seven.textContent).not.toContain("as completed");

    // EG-12: closed as not planned.
    const twelve = rowOf("issue EG-12");
    expect(within(twelve).getByRole("img", { name: "Closed as not planned" })).toBeInTheDocument();
    expect(twelve.textContent).toContain("by minh was closed as not planned");

    // EG-13: no dbt:cr:read — a count and no pull request name.
    const thirteen = rowOf("issue EG-13");
    expect(thirteen.textContent).toContain("2 linked pull requests");
    expect(thirteen.textContent).not.toContain("Book refunds on the order day");
  });

  it("keeps the search in the box and in the URL, menus change it, Back restores, Clear clears", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await waitFor(() => expect(locQ()).toBe("is:open"));
    expect(searchBox().value).toBe("is:open");
    expect(qOf(issueCalls()[0]!.path)).toBe("is:open");

    // Typing alone sends nothing; Enter sends.
    const before = issueCalls().length;
    await user.clear(searchBox());
    await user.type(searchBox(), "bug");
    expect(screen.getByTestId("loc")).toHaveTextContent("q=is%3Aopen");
    expect(issueCalls()).toHaveLength(before);
    await user.keyboard("{Enter}");
    await waitFor(() => expect(locQ()).toBe("bug"));
    await waitFor(() => expect(issueCalls().at(-1)!.path).toContain("q=bug"));
    expect(searchBox().value).toBe("bug");

    // Labels adds terms; the others replace.
    await user.click(screen.getByRole("button", { name: "Labels" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "airflow" }));
    await waitFor(() => expect(locQ()).toBe("bug label:airflow"));
    expect(searchBox().value).toBe("bug label:airflow");

    await user.click(screen.getByRole("button", { name: "Labels" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "dbt" }));
    await waitFor(() => expect(locQ()).toBe("bug label:airflow label:dbt"));

    await user.click(screen.getByRole("button", { name: "Types" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "Bug" }));
    await waitFor(() => expect(locQ()).toBe("bug label:airflow label:dbt type:bug"));

    await user.click(screen.getByRole("button", { name: "Types" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "Feature" }));
    await waitFor(() => expect(locQ()).toBe("bug label:airflow label:dbt type:feature"));
    expect(searchBox().value).not.toContain("type:bug");

    await user.click(screen.getByRole("button", { name: "Author" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "minh" }));
    await waitFor(() => expect(locQ()).toBe("bug label:airflow label:dbt type:feature author:minh"));

    await user.click(screen.getByRole("button", { name: "Author" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "lan" }));
    await waitFor(() => expect(locQ()).toBe("bug label:airflow label:dbt type:feature author:lan"));
    expect(searchBox().value).not.toContain("author:minh");

    await user.click(screen.getByRole("button", { name: "Assignees" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "ha" }));
    await waitFor(() => expect(locQ()).toBe("bug label:airflow label:dbt type:feature author:lan assignee:ha"));

    await user.click(screen.getByRole("button", { name: "Milestones" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "2027-01" }));
    await waitFor(() =>
      expect(locQ()).toBe("bug label:airflow label:dbt type:feature author:lan assignee:ha milestone:2027-01"),
    );
    expect(searchBox().value).toBe("bug label:airflow label:dbt type:feature author:lan assignee:ha milestone:2027-01");

    // Back restores the previous search, in the box too.
    await user.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(locQ()).toBe("bug label:airflow label:dbt type:feature author:lan assignee:ha"));
    expect(searchBox().value).toBe("bug label:airflow label:dbt type:feature author:lan assignee:ha");

    // Clear filter empties the search.
    await user.click(screen.getByRole("button", { name: "Clear filter" }));
    await waitFor(() => expect(locQ()).toBe(""));
    expect(searchBox().value).toBe("");
  });

  it("Assigned to me is a toggle for assignee:@me", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    const toggle = screen.getByRole("button", { name: "Assigned to me" });
    expect(toggle).toHaveAttribute("aria-pressed", "false");
    await user.click(toggle);
    await waitFor(() => expect(locQ()).toBe("is:open assignee:@me"));
    expect(toggle).toHaveAttribute("aria-pressed", "true");
    await waitFor(() => expect(qOf(issueCalls().at(-1)!.path)).toBe("is:open assignee:@me"));
    await user.click(toggle);
    await waitFor(() => expect(locQ()).toBe("is:open"));
    expect(toggle).toHaveAttribute("aria-pressed", "false");
  });

  it("typing letter by letter sends nothing before Enter, and an older slow answer never replaces a newer one", async () => {
    const user = userEvent.setup();
    const slow = issue({ number: 21, key: "EG-21", title: "Slow old answer", created_at: ago(2) });
    const fast = issue({ number: 22, key: "EG-22", title: "Fast new answer", created_at: ago(2) });
    let releaseSlow!: () => void;
    const slowGate = new Promise<void>((resolve) => (releaseSlow = resolve));
    h.reply = async (method, path) => {
      const q = qOf(path);
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) {
        if (q === "bug") {
          await slowGate;
          return issuePage([slow], 5, 3);
        }
        if (q === "bugz") return issuePage([fast], 5, 3);
        return issuePage(ISSUES, 5, 3);
      }
      return defaults(method, path);
    };
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    const before = issueCalls().length;
    await user.clear(searchBox());
    await user.type(searchBox(), "bug");
    expect(issueCalls()).toHaveLength(before);
    await user.keyboard("{Enter}");
    await waitFor(() => expect(qOf(issueCalls().at(-1)!.path)).toBe("bug"));
    await user.type(searchBox(), "z");
    expect(issueCalls()).toHaveLength(before + 1);
    await user.keyboard("{Enter}");
    expect(await screen.findByRole("link", { name: "Fast new answer" })).toBeInTheDocument();
    releaseSlow();
    await waitFor(() => expect(issueCalls().some((c) => qOf(c.path) === "bug")).toBe(true));
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.getByRole("link", { name: "Fast new answer" })).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Slow old answer" })).not.toBeInTheDocument();
  });

  it("shows a bad search under the box and keeps the list", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    h.reply = (method, path) => {
      if (qOf(path) === "is:banana") {
        return new ApiError(400, "Unknown search term", "plan_search_invalid", {
          error: "Unknown search term",
          code: "plan_search_invalid",
          details: { term: "is:banana" },
        });
      }
      return defaults(method, path);
    };
    await user.clear(searchBox());
    await user.type(searchBox(), "is:banana{Enter}");
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("is:banana");
    expect(alert).toHaveTextContent(/not a valid search filter/i);
    expect(screen.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeInTheDocument();
    expect(searchBox().value).toBe("is:banana");
  });

  it("writes the id when two people share one name", async () => {
    const user = userEvent.setup();
    const sameOne = person({ id: "u-sam-1", display_name: "sam", hint: "s.one" });
    const sameTwo = person({ id: "u-sam-2", display_name: "sam", hint: "s.two" });
    h.reply = (method, path) => {
      if (path.endsWith("/dbt/plan/people")) return { people: [sameOne, sameTwo, PERSON.minh] };
      return defaults(method, path);
    };
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await user.click(screen.getByRole("button", { name: "Assignees" }));
    // Both Sam rows carry their hint so they can be told apart; clicking one writes its id.
    const samOne = await screen.findByRole("menuitemcheckbox", { name: /sam.*s\.one/i });
    await user.click(samOne);
    await waitFor(() => expect(locQ()).toBe("is:open assignee:u-sam-1"));

    // A person with a unique name writes the name.
    await user.click(screen.getByRole("button", { name: "Assignees" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "minh" }));
    await waitFor(() => expect(locQ()).toBe("is:open assignee:minh"));
  });

  it("creates an issue: empty title refused, fields sent, opens the new issue", async () => {
    const user = userEvent.setup();
    let body: unknown;
    h.reply = (method, path, b) => {
      if (method === "POST" && path.endsWith("/dbt/plan/issues")) {
        body = b;
        return issueDetail({ number: 11, key: "EG-11", title: "New issue title", description: "Details", type: "bug" });
      }
      return defaults(method, path);
    };
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await user.click(screen.getByRole("button", { name: "New issue" }));
    const dialog = await screen.findByRole("dialog", { name: "Create new issue" });

    // Empty title refused, no request.
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    expect(within(dialog).getByRole("alert")).toHaveTextContent("Add a title");
    expect(h.calls.filter((c) => c.method === "POST")).toHaveLength(0);

    await user.type(within(dialog).getByLabelText("Add a title"), "New issue title");
    await user.type(within(dialog).getByLabelText("Add a description"), "Details");
    await user.click(within(dialog).getByRole("combobox", { name: "Type" }));
    await user.click(await screen.findByRole("option", { name: "Bug" }));
    await user.click(within(dialog).getByRole("button", { name: "Create" }));

    expect(await screen.findByText("issue EG-11")).toBeInTheDocument();
    expect(screen.getByTestId("loc")).toHaveTextContent("/pipelines/acme/issues/EG-11");
    expect(body).toMatchObject({ title: "New issue title", description: "Details", type: "bug" });
  });

  it("Enter twice creates one issue", async () => {
    const user = userEvent.setup();
    let resolvePost!: (value: unknown) => void;
    h.reply = (method, path) => {
      if (method === "POST" && path.endsWith("/dbt/plan/issues")) {
        return new Promise((resolve) => (resolvePost = resolve));
      }
      return defaults(method, path);
    };
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await user.click(screen.getByRole("button", { name: "New issue" }));
    const dialog = await screen.findByRole("dialog", { name: "Create new issue" });
    await user.type(within(dialog).getByLabelText("Add a title"), "One issue");
    await user.keyboard("{Enter}{Enter}");
    await waitFor(() => expect(h.calls.filter((c) => c.method === "POST")).toHaveLength(1));
    resolvePost(issueDetail({ number: 11, key: "EG-11", title: "One issue" }));
    expect(await screen.findByText("issue EG-11")).toBeInTheDocument();
    expect(h.calls.filter((c) => c.method === "POST")).toHaveLength(1);
  });

  it("does not send an Enter that ends an IME composition", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await user.click(screen.getByRole("button", { name: "New issue" }));
    const dialog = await screen.findByRole("dialog", { name: "Create new issue" });
    const title = within(dialog).getByLabelText("Add a title");
    await user.type(title, "Tiếng Việt");
    fireEvent.compositionStart(title);
    fireEvent.keyDown(title, { key: "Enter", isComposing: true });
    fireEvent.compositionEnd(title);
    fireEvent.keyDown(title, { key: "Enter", isComposing: true });
    expect(h.calls.filter((c) => c.method === "POST")).toHaveLength(0);
    expect(within(dialog).getByLabelText("Add a title")).toHaveValue("Tiếng Việt");
  });

  it("a failed create shows the server's message and keeps the text", async () => {
    const user = userEvent.setup();
    h.reply = (method, path) => {
      if (method === "POST" && path.endsWith("/dbt/plan/issues")) {
        return new ApiError(422, "The title is too long.", "plan_text_too_long", {
          error: "The title is too long.",
          code: "plan_text_too_long",
          details: { field: "title", max: 200 },
        });
      }
      return defaults(method, path);
    };
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await user.click(screen.getByRole("button", { name: "New issue" }));
    const dialog = await screen.findByRole("dialog", { name: "Create new issue" });
    await user.type(within(dialog).getByLabelText("Add a title"), "A very long title");
    await user.type(within(dialog).getByLabelText("Add a description"), "Keep this");
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("The title is too long.");
    expect(within(dialog).getByLabelText("Add a title")).toHaveValue("A very long title");
    expect(within(dialog).getByLabelText("Add a description")).toHaveValue("Keep this");
    expect(screen.getByRole("dialog", { name: "Create new issue" })).toBeInTheDocument();
  });
});

describe("Issues list states", () => {
  it("loading shows a skeleton and the box still works", async () => {
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) return new Promise(() => {});
      return defaults(method, path);
    };
    renderPage();
    expect(await screen.findByTestId("list-skeleton")).toBeInTheDocument();
    expect(searchBox()).toBeInTheDocument();
    expect(searchBox().value).toBe("is:open");
  });

  it("shows the first-run empty state", async () => {
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) return issuePage([], 0, 0);
      return defaults(method, path);
    };
    renderPage();
    expect(await screen.findByText("Plan your first piece of work")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "New issue" }).length).toBeGreaterThan(0);
  });

  it("says nothing matches and Clear filters sets is:open", async () => {
    const user = userEvent.setup();
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) {
        return qOf(path) === "type:bug" ? issuePage([], 5, 3) : issuePage(ISSUES, 5, 3);
      }
      return defaults(method, path);
    };
    renderPage("/pipelines/acme/issues?q=type%3Abug");
    expect(await screen.findByText("No results")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Clear filters" }));
    await waitFor(() => expect(locQ()).toBe("is:open"));
    expect(await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeInTheDocument();
  });

  it("shows an error with the server's message and Retry, and keeps typed text", async () => {
    const user = userEvent.setup();
    let failed = true;
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) {
        if (failed) return new ApiError(400, "The issue list could not be read.", "invalid_input");
        return issuePage(ISSUES, 5, 3);
      }
      return defaults(method, path);
    };
    renderPage();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("The issue list could not be read.");
    await user.clear(searchBox());
    await user.type(searchBox(), "abc");
    failed = false;
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeInTheDocument();
    expect(searchBox().value).toBe("abc");
  });

  it("says so in plain words without dbt:plan:read, and makes no list request", async () => {
    h.perms = new Set(["dbt:read"]);
    renderPage();
    expect(
      await screen.findByText("You need the dbt:plan:read permission to read issues in this workspace."),
    ).toBeInTheDocument();
    expect(issueCalls()).toHaveLength(0);
  });

  it("shows Forbidden when the server refuses the read with 403", async () => {
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) {
        return new ApiError(403, "This module is switched off for this workspace.", "feature_disabled");
      }
      return defaults(method, path);
    };
    renderPage();
    expect(await screen.findByText("This module is switched off for this workspace.")).toBeInTheDocument();
  });

  it.each([501, 404])("says the issues API is not available on %s and does not break", async (status) => {
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) {
        return new ApiError(status, status === 501 ? "not implemented" : "unavailable");
      }
      return defaults(method, path);
    };
    renderPage();
    expect(await screen.findByRole("heading", { name: "Issues aren't available yet" })).toBeInTheDocument();
    expect(screen.getByText(/does not have the issues API yet/i)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Open Pipelines" })).toHaveAttribute("href", "/pipelines/acme");
  });

  it("a passing 503 shows the server's message and Retry, not the unavailable page", async () => {
    const user = userEvent.setup();
    let busy = true;
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) {
        if (busy) return new ApiError(503, "The server is busy.", "service_unavailable");
        return issuePage(ISSUES, 5, 3);
      }
      return defaults(method, path);
    };
    renderPage();
    expect(await screen.findByRole("alert")).toHaveTextContent("The server is busy.");
    expect(screen.queryByRole("heading", { name: "Issues aren't available yet" })).not.toBeInTheDocument();
    busy = false;
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeInTheDocument();
  });

  it("drops the previous workspace's rows at once when the workspace changes", async () => {
    const user = userEvent.setup();
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/other/dbt/plan/issues")) return new Promise(() => {});
      return defaults(method, path);
    };
    function Switch() {
      const navigate = useNavigate();
      return (
        <button type="button" onClick={() => navigate("/pipelines/other/issues")}>
          Switch workspace
        </button>
      );
    }
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } });
    render(
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={["/pipelines/acme/issues"]}>
          <Routes>
            <Route
              path="/pipelines/:workspace/issues"
              element={
                <>
                  <IssuesPage />
                  <Switch />
                </>
              }
            />
          </Routes>
        </MemoryRouter>
      </QueryClientProvider>,
    );
    expect(await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Switch workspace" }));
    await waitFor(() =>
      expect(screen.queryByRole("link", { name: "Nightly import from the bank fails on Mondays" })).not.toBeInTheDocument(),
    );
    expect(document.querySelector('a[href="/pipelines/other/issues/EG-6"]')).toBeNull();
  });

  it("writes the person's id when their name has a quote, a comma or a space", async () => {
    const user = userEvent.setup();
    const quoted = person({ id: "u-quote", display_name: 'Minh "the" one' });
    const comma = person({ id: "u-comma", display_name: "An, B" });
    const spaced = person({ id: "u-space", display_name: "Nguyen Van A" });
    h.reply = (method, path) => {
      if (path.endsWith("/dbt/plan/people")) return { people: [quoted, comma, spaced] };
      return defaults(method, path);
    };
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await user.click(screen.getByRole("button", { name: "Author" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: /Minh "the" one/ }));
    await waitFor(() => expect(locQ()).toBe("is:open author:u-quote"));

    await user.click(screen.getByRole("button", { name: "Author" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: /An, B/ }));
    await waitFor(() => expect(locQ()).toBe("is:open author:u-comma"));

    await user.click(screen.getByRole("button", { name: "Assignees" }));
    await user.click(await screen.findByRole("menuitemcheckbox", { name: /Nguyen Van A/ }));
    await waitFor(() => expect(locQ()).toBe("is:open author:u-comma assignee:u-space"));
  });

  it("Author and Assignees menus search people through the API, so the 11th person can be found", async () => {
    const user = userEvent.setup();
    const firstTen = Array.from({ length: 10 }, (_, i) => person({ id: `u-${i}`, display_name: `person-${i + 1}` }));
    const eleventh = person({ id: "u-11", display_name: "eleven" });
    const peopleCalls: string[] = [];
    h.reply = (method, path) => {
      const url = new URL(path, "http://x");
      if (url.pathname.endsWith("/dbt/plan/people")) {
        peopleCalls.push(url.search);
        const q = url.searchParams.get("q") ?? "";
        return { people: q === "eleven" ? [eleventh] : firstTen };
      }
      return defaults(method, path);
    };
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await user.click(screen.getByRole("button", { name: "Author" }));
    const authorSearch = await screen.findByRole("textbox", { name: "Search people" });
    await user.type(authorSearch, "eleven");
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "eleven" }));
    await waitFor(() => expect(locQ()).toBe("is:open author:eleven"));
    expect(peopleCalls.some((s) => s.includes("q=eleven"))).toBe(true);

    await user.click(screen.getByRole("button", { name: "Assignees" }));
    const assigneeSearch = await screen.findByRole("textbox", { name: "Search people" });
    await user.type(assigneeSearch, "eleven");
    await user.click(await screen.findByRole("menuitemcheckbox", { name: "eleven" }));
    await waitFor(() => expect(locQ()).toBe("is:open author:eleven assignee:eleven"));
  });

  it("read only: no New issue", async () => {
    h.perms = new Set(["dbt:read", "dbt:plan:read"]);
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    expect(screen.queryAllByRole("button", { name: "New issue" })).toHaveLength(0);
  });

  it("shows more pages of a large result set", async () => {
    const user = userEvent.setup();
    const first = Array.from({ length: 25 }, (_, i) =>
      issue({ number: i + 1, key: `EG-${i + 1}`, title: `Page one issue ${i + 1}`, created_at: ago(2) }),
    );
    const next = issue({ number: 26, key: "EG-26", title: "Page two issue 26", created_at: ago(2) });
    h.reply = (method, path) => {
      if (method === "GET" && path.startsWith("/ws/acme/dbt/plan/issues")) {
        const url = new URL(path, "http://x");
        if (url.searchParams.get("cursor") === "c2") return issuePage([next], 10000, 10000, null);
        return issuePage(first, 10000, 10000, "c2");
      }
      return defaults(method, path);
    };
    renderPage();
    expect(await screen.findByRole("link", { name: "Page one issue 1" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Show more" }));
    expect(await screen.findByRole("link", { name: "Page two issue 26" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Page one issue 1" })).toBeInTheDocument();
    const second = issueCalls().at(-1)!;
    expect(new URL(second.path, "http://x").searchParams.get("cursor")).toBe("c2");
    expect(screen.queryByRole("button", { name: "Show more" })).not.toBeInTheDocument();
  });

  it("Labels menu offers Edit labels, which opens the labels dialog", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    await user.click(screen.getByRole("button", { name: "Labels" }));
    await user.click(await screen.findByRole("menuitem", { name: "Edit labels" }));
    const dialog = await screen.findByRole("dialog", { name: "Labels" });
    expect(within(dialog).getByText("airflow")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Rename airflow" })).toBeInTheDocument();
  });

  it("c opens New issue and / focuses the search box; inside the field they do nothing", async () => {
    localStorage.clear();
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    fireEvent.keyDown(window, { key: "c" });
    const dialog = await screen.findByRole("dialog", { name: "Create new issue" });
    expect(dialog).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "c" });
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    fireEvent.keyDown(window, { key: "/" });
    const search = searchBox();
    expect(search).toHaveFocus();
    fireEvent.keyDown(search, { key: "c" });
    expect(screen.queryByRole("dialog", { name: "Create new issue" })).not.toBeInTheDocument();
  });

  it("a read-only reader can focus the search but cannot open New issue with c", async () => {
    localStorage.clear();
    h.perms = new Set(["dbt:read", "dbt:plan:read"]);
    renderPage();
    await screen.findByRole("link", { name: "Nightly import from the bank fails on Mondays" });
    fireEvent.keyDown(window, { key: "c" });
    expect(screen.queryByRole("dialog", { name: "Create new issue" })).not.toBeInTheDocument();
    fireEvent.keyDown(window, { key: "/" });
    expect(searchBox()).toHaveFocus();
  });
});
