import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation, useNavigate } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

// These tests cover the editing code, which is switched off for legacy workflows (R1.5 PR8): turn it on.
vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/lib/monacoYaml", () => ({ configureFlowYaml: vi.fn() }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

import FlowDetail from "@/routes/workflows/FlowDetail";
import { FakeWorkflowServer, FLOW_ID, flowSource, WS } from "./fakeWorkflowServer";
import { resetMonacoStub, stub } from "./monacoStub";


/**
 * The Revisions tab (W7a Task 7), through the real flow page, its orval hooks
 * and the fake server (FE-TEST-1): restore is the page's save path, so the
 * page is what is under test.
 */

const V1 = flowSource("first");
const V2 = flowSource("second");
const V3 = flowSource("third");

let server: FakeWorkflowServer;
let client: QueryClient;

beforeEach(() => {
  resetMonacoStub();
  toast.success.mockReset();
  toast.error.mockReset();
  toast.warning.mockReset();
  localStorage.clear();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

function Where() {
  const location = useLocation();
  const navigate = useNavigate();
  return (
    <>
      <output data-testid="path">{location.pathname}</output>
      <output data-testid="search">{location.search}</output>
      <button type="button" onClick={() => navigate(-1)}>
        Browser back
      </button>
    </>
  );
}

function renderAt(tab = "revisions", search = "") {
  server.install();
  client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[`${legacyWorkflowsBase(WS)}/flows/${FLOW_ID}/${tab}${search}`]}>
        <Routes>
          <Route path={`${legacyWorkflowsBase(":workspace")}/flows/:id/:tab`} element={<FlowDetail />} />
        </Routes>
        <Where />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

/**
 * Versions v1..vn of `sources`, published in order (so the fake server lists
 * them OLDEST first, the opposite of the real one, and the page must sort),
 * then the saved draft set to `draft`.
 */
function flowWithVersions(sources: string[], draft: string, extra: Partial<{ can_manage: boolean }> = {}) {
  server = new FakeWorkflowServer({ source: sources[0], ...extra });
  sources.forEach((s, i) => {
    server.flow = { ...server.flow!, source: s };
    const v = server.publishNow(`note ${i + 1}`);
    v.created_by_name = i === 0 ? null : `Author ${i + 1}`;
  });
  server.flow = { ...server.flow!, source: draft };
}

const search = () => screen.getByTestId("search").textContent ?? "";
const lastDiff = () => stub.diffs[stub.diffs.length - 1];

describe("FlowRevisions: the list", () => {
  it("lists every version newest first with its note, author and time, and marks the latest", async () => {
    flowWithVersions([V1, V2, V3], V3);
    renderAt();
    // The file's first render pays for the flow page's lazy chunks: the wait the other flow-page
    // tests give it (`LONG` in FlowDetail.test.tsx).
    const table = await screen.findByRole("table", undefined, { timeout: 3000 });
    const rows = within(table).getAllByRole("row").slice(1);
    expect(rows.map((r) => within(r).getByRole("link").textContent)).toEqual(["v3", "v2", "v1"]);
    expect(within(rows[0]).getByText("Latest")).toBeInTheDocument();
    expect(within(rows[1]).queryByText("Latest")).not.toBeInTheDocument();
    expect(within(rows[0]).getByText("note 3")).toBeInTheDocument();
    expect(within(rows[0]).getByText("Author 3")).toBeInTheDocument();
    // No author name: a dash, never an id or a member lookup.
    expect(within(rows[2]).getByText("—")).toBeInTheDocument();
    expect(server.calls.some((c) => c.path.includes("members"))).toBe(false);
    const created = new Date(server.versions[0].created_at).toLocaleString();
    expect(within(rows[2]).getByText(created)).toBeInTheDocument();
    // The saved draft is v3's text: content, not a timestamp.
    expect(within(rows[0]).getByText("Matches draft")).toBeInTheDocument();
    expect(within(rows[1]).queryByText("Matches draft")).not.toBeInTheDocument();
  });

  it("shows a skeleton while the versions load", async () => {
    flowWithVersions([V1], V1);
    let open!: () => void;
    server.versionsGate = new Promise((r) => { open = r; });
    renderAt();
    expect(await screen.findByTestId("list-skeleton")).toBeInTheDocument();
    expect(screen.queryByText("No versions yet")).not.toBeInTheDocument();
    open();
    expect(await screen.findByRole("link", { name: "v1" })).toBeInTheDocument();
  });

  it("says a failed read and retries, never showing it as no versions", async () => {
    flowWithVersions([V1], V1);
    server.versionsReply = { status: 503, body: { error: "the database is unavailable" } };
    renderAt();
    expect(await screen.findByText(/The versions could not be loaded: the database is unavailable/)).toBeInTheDocument();
    expect(screen.queryByText("No versions yet")).not.toBeInTheDocument();
    server.versionsReply = null;
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("link", { name: "v1" })).toBeInTheDocument();
  });

});

describe("FlowRevisions: selecting and comparing", () => {
  it("disposes the previous version's model when another version is shown, never the one on screen", async () => {
    flowWithVersions([V1, V2, V3], V3);
    const revision = (v: number) => `inmemory://egret/revision/${encodeURIComponent(FLOW_ID)}/v${v}.yaml`;
    const { unmount } = renderAt();
    expect(await screen.findByRole("textbox", { name: "v3 source" })).toHaveValue(V3);

    await userEvent.click(screen.getByRole("link", { name: "v1" }));
    expect(await screen.findByRole("textbox", { name: "v1 source" })).toHaveValue(V1);
    await waitFor(() => expect(stub.disposed).toEqual([revision(3)]));

    await userEvent.click(screen.getByRole("link", { name: "v2" }));
    expect(await screen.findByRole("textbox", { name: "v2 source" })).toHaveValue(V2);
    await waitFor(() => expect(stub.disposed).toEqual([revision(3), revision(1)]));
    // One revision model is left: the one on screen, intact.
    expect([...stub.models.keys()].filter((k) => k.startsWith("inmemory://egret/revision/"))).toEqual([revision(2)]);
    expect(stub.models.get(revision(2))?.disposed).toBe(false);

    // Back to a version already seen: a fresh model with that version's text.
    await userEvent.click(screen.getByRole("link", { name: "v1" }));
    expect(await screen.findByRole("textbox", { name: "v1 source" })).toHaveValue(V1);
    await waitFor(() => expect(stub.disposed).toEqual([revision(3), revision(1), revision(2)]));

    // On unmount the model shown last goes too: the library disposes it, after the page's
    // cleanup has left it alone because it was still mounted.
    unmount();
    expect(stub.disposed).toContain(revision(1));
    expect([...stub.models.keys()].filter((k) => k.startsWith("inmemory://egret/revision/"))).toEqual([]);
  });

  it("shows the latest version's YAML, and a selected version's, with ?v= in the URL and Back walking it", async () => {
    flowWithVersions([V1, V2], V2);
    renderAt();
    expect(await screen.findByRole("textbox", { name: "v2 source" })).toHaveValue(V2);
    await userEvent.click(screen.getByRole("link", { name: "v1" }));
    expect(search()).toBe("?v=1");
    expect(await screen.findByRole("textbox", { name: "v1 source" })).toHaveValue(V1);
    expect(screen.getByRole("link", { name: "v1" })).toHaveAttribute("aria-current", "true");
    await userEvent.click(screen.getByRole("button", { name: "Browser back" }));
    expect(search()).toBe("");
    expect(await screen.findByRole("textbox", { name: "v2 source" })).toHaveValue(V2);
  });

  it("compares with the current draft: the diff gets the version on the left and the saved draft on the right", async () => {
    const draft = flowSource("draft");
    flowWithVersions([V1, V2], draft);
    renderAt("revisions", "?v=1");
    await screen.findByRole("textbox", { name: "v1 source" });
    await userEvent.click(screen.getByRole("combobox", { name: "Compare with" }));
    await userEvent.click(await screen.findByRole("option", { name: "Current draft" }));
    expect(new URLSearchParams(search()).get("compare")).toBe("draft");
    expect(new URLSearchParams(search()).get("v")).toBe("1");
    expect(await screen.findByRole("textbox", { name: "Original" })).toHaveValue(V1);
    expect(screen.getByRole("textbox", { name: "Modified" })).toHaveValue(draft);
    expect(lastDiff()).toMatchObject({ original: V1, modified: draft, language: "yaml" });
    expect(screen.getByTestId("revision-diff-labels")).toHaveTextContent(/^v1Current draft$/);
  });

  it("compares two versions with the older on the left, whichever is selected", async () => {
    flowWithVersions([V1, V2, V3], V3);
    renderAt("revisions", "?v=3&compare=1");
    expect(await screen.findByRole("textbox", { name: "Original" })).toHaveValue(V1);
    expect(screen.getByRole("textbox", { name: "Modified" })).toHaveValue(V3);
    // Selecting the compare target itself drops the comparison rather than diffing a version with itself.
    await userEvent.click(screen.getByRole("link", { name: "v1" }));
    expect(search()).toBe("?v=1");
    expect(await screen.findByRole("textbox", { name: "v1 source" })).toHaveValue(V1);
    await userEvent.click(screen.getByRole("combobox", { name: "Compare with" }));
    expect(screen.queryByRole("option", { name: "v1" })).not.toBeInTheDocument();
    await userEvent.click(await screen.findByRole("option", { name: "v2" }));
    expect(screen.getByRole("textbox", { name: "Original" })).toHaveValue(V1);
    expect(screen.getByRole("textbox", { name: "Modified" })).toHaveValue(V2);
    // "Nothing" goes back to one version's YAML.
    await userEvent.click(screen.getByRole("combobox", { name: "Compare with" }));
    await userEvent.click(await screen.findByRole("option", { name: "Nothing" }));
    expect(search()).toBe("?v=1");
    expect(await screen.findByRole("textbox", { name: "v1 source" })).toBeInTheDocument();
  });

  it("says when ?v= names no version, and shows the latest", async () => {
    flowWithVersions([V1, V2], V2);
    renderAt("revisions", "?v=9");
    expect(await screen.findByText("There is no version 9; showing v2, the latest.")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "v2 source" })).toHaveValue(V2);
  });
});

describe("FlowRevisions: notices", () => {
  it("says when ?compare= names no version, or the selected one, and shows the version alone", async () => {
    flowWithVersions([V1, V2], V2);
    const view = renderAt("revisions", "?v=1&compare=9");
    expect(await screen.findByText("Cannot compare with version 9; showing v1 alone.")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "v1 source" })).toHaveValue(V1);
    view.unmount();
    renderAt("revisions", "?v=1&compare=1");
    expect(await screen.findByText("Cannot compare with the same version; showing v1 alone.")).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Original" })).not.toBeInTheDocument();
  });

  it("says when the version and the draft have the same text", async () => {
    flowWithVersions([V1, V2], V1);
    renderAt("revisions", "?v=1&compare=draft");
    // By text: the harness's `<output>` elements are role="status" too.
    expect(await screen.findByText("v1 and Current draft have the same text.")).toHaveAttribute("role", "status");
    expect(screen.getByRole("textbox", { name: "Modified" })).toHaveValue(V1);
  });
});
