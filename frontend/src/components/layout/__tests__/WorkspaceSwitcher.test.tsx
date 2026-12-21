/**
 * WorkspaceSwitcher test
 *
 * Radix Select has several jsdom incompatibilities:
 * 1. `hasPointerCapture` / `setPointerCapture` / `releasePointerCapture` are not
 *    implemented by jsdom — polyfilled below.
 * 2. `scrollIntoView` is not implemented by jsdom — polyfilled below.
 * 3. Radix portals render into `document.body` so options appear outside the
 *    component tree but still in screen queries.
 *
 * With these polyfills the real click-through interaction works: click trigger
 * to open, click option to select, assert navigation.
 */
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Routes, Route, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, expect, test, vi } from "vitest";
import { WorkspaceSwitcher } from "@/components/layout/WorkspaceSwitcher";

afterEach(() => vi.restoreAllMocks());

function LocationProbe() {
  return <span data-testid="loc">{useLocation().pathname}</span>;
}

test("selecting a workspace navigates to /explore/:slug", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(JSON.stringify([{ id: "1", slug: "sales", name: "Sales" }]), {
      status: 200,
    }),
  );
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const user = userEvent.setup();

  render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/other"]}>
        <Routes>
          <Route path="/explore/:workspace" element={<WorkspaceSwitcher />} />
          <Route path="*" element={<WorkspaceSwitcher />} />
        </Routes>
        <Routes>
          <Route path="*" element={<LocationProbe />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );

  // Wait for the trigger to appear (workspace list may still be loading)
  const trigger = await screen.findByLabelText("Workspace");

  // Open the Select dropdown
  await user.click(trigger);

  // The option is rendered in a Radix portal into document.body — wait for it
  const option = await screen.findByText("Sales");
  await user.click(option);

  // Assert navigation to the selected workspace
  await waitFor(() =>
    expect(screen.getByTestId("loc").textContent).toBe("/explore/sales"),
  );
});

test("switching workspace while on Concurrency pools opens the new workspace, not a missing page", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response(JSON.stringify([{ id: "1", slug: "sales", name: "Sales" }]), { status: 200 }));
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/other/settings/pools/lake_write"]}>
        <Routes>
          <Route path="/explore/:workspace/*" element={<WorkspaceSwitcher />} />
        </Routes>
        <Routes>
          <Route path="*" element={<LocationProbe />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  await user.click(await screen.findByLabelText("Workspace"));
  await user.click(await screen.findByText("Sales"));
  await waitFor(() => expect(screen.getByTestId("loc").textContent).toBe("/explore/sales"));
});

function renderAt(path: string, workspaces: unknown[]) {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response(JSON.stringify(workspaces), { status: 200 }));
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path="/pipelines/:workspace/*" element={<WorkspaceSwitcher />} />
        </Routes>
        <Routes>
          <Route path="*" element={<LocationProbe />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}
const WS = [
  { id: "1", slug: "acme", name: "Acme", features: ["dbt"], permissions: ["dbt:read"] },
  { id: "2", slug: "globex", name: "Globex", features: ["dbt"], permissions: ["dbt:read"] },
  { id: "3", slug: "nodbt", name: "NoDbt", features: ["sql_lab"], permissions: ["dbt:read"] },
];

test("in Pipelines the list holds only workspaces with dbt + dbt:read", async () => {
  renderAt("/pipelines/acme", WS);
  await userEvent.setup().click(await screen.findByLabelText("Workspace"));
  expect(await screen.findByText("Globex")).toBeInTheDocument();
  expect(screen.queryByText("NoDbt")).not.toBeInTheDocument();
});

test.each([
  ["/pipelines/acme/home", "/pipelines/globex/home"],
  ["/pipelines/acme/settings/projects", "/pipelines/globex/settings/projects"],
  // no such route in Pipelines (Pools stays under Explore settings): falls back to the index
  ["/pipelines/acme/settings/pools", "/pipelines/globex"],
  ["/pipelines/acme", "/pipelines/globex"],
  // a page that carries an id does not exist in the other workspace
  ["/pipelines/acme/runs/p1/r1", "/pipelines/globex"],
  ["/pipelines/acme/p1/nightly", "/pipelines/globex"],
])("switching workspace in Pipelines: %s -> %s", async (from, to) => {
  renderAt(from, WS);
  const user = userEvent.setup();
  await user.click(await screen.findByLabelText("Workspace"));
  await user.click(await screen.findByText("Globex"));
  await waitFor(() => expect(screen.getByTestId("loc")).toHaveTextContent(to));
  expect(screen.getByTestId("loc").textContent).toBe(to);
});

test.each([
  ["a viewer (dataset:read)", ["dbt:read", "dataset:read"], "/pipelines/globex/connections"],
  ["an editor (query:run)", ["dbt:read", "query:run"], "/pipelines/globex/connections"],
  ["neither key", ["dbt:read"], "/pipelines/globex"],
])("switching from Connections in Pipelines as %s", async (_n, perms, to) => {
  renderAt("/pipelines/acme/connections", [WS[0], { ...WS[1], permissions: perms }]);
  const user = userEvent.setup();
  await user.click(await screen.findByLabelText("Workspace"));
  await user.click(await screen.findByText("Globex"));
  await waitFor(() => expect(screen.getByTestId("loc").textContent).toBe(to));
});

// KI-181: a workspace reached only through a shared app is listed, apart from the caller's own.
test("a share-only workspace is listed under 'Shared with you', apart from the memberships", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(
      JSON.stringify([
        { id: "1", slug: "sales", name: "Sales", features: ["apps"], permissions: [], access: "member" },
        { id: "2", slug: "partner", name: "Partner", features: ["apps"], permissions: [], access: "shared" },
      ]),
      { status: 200 },
    ),
  );
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/sales/apps"]}>
        <Routes>
          <Route path="/explore/:workspace/*" element={<WorkspaceSwitcher />} />
        </Routes>
        <Routes>
          <Route path="*" element={<LocationProbe />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  await user.click(await screen.findByLabelText("Workspace"));
  const label = await screen.findByText("Shared with you");
  const partner = await screen.findByRole("option", { name: "Partner" });
  const sales = await screen.findByRole("option", { name: "Sales" });
  // Partner sits after the label, Sales before it (label is in the shared group only).
  expect(label.compareDocumentPosition(partner) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(label.compareDocumentPosition(sales) & Node.DOCUMENT_POSITION_PRECEDING).toBeTruthy();
  await user.click(partner);
  await waitFor(() => expect(screen.getByTestId("loc").textContent).toBe("/explore/partner"));
});

test("with only memberships there is no 'Shared with you' label", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(JSON.stringify([{ id: "1", slug: "sales", name: "Sales", access: "member" }]), { status: 200 }),
  );
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/sales"]}>
        <Routes>
          <Route path="/explore/:workspace/*" element={<WorkspaceSwitcher />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  await user.click(await screen.findByLabelText("Workspace"));
  expect(await screen.findByRole("option", { name: "Sales" })).toBeInTheDocument();
  expect(screen.queryByText("Shared with you")).not.toBeInTheDocument();
});

test("in Pipelines a share-only workspace is not offered", async () => {
  renderAt("/pipelines/acme", [
    WS[0],
    { id: "9", slug: "partner", name: "Partner", features: ["dbt", "apps"], permissions: ["dbt:read"], access: "shared" },
  ]);
  await userEvent.setup().click(await screen.findByLabelText("Workspace"));
  await screen.findByRole("option", { name: "Acme" });
  expect(screen.queryByRole("option", { name: "Partner" })).not.toBeInTheDocument();
});

test("the compact trigger names the current workspace and still opens the menu", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(
      JSON.stringify([
        { id: "1", slug: "acme", name: "Acme" },
        { id: "2", slug: "globex", name: "Globex" },
      ]),
      { status: 200 },
    ),
  );
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/acme"]}>
        <Routes>
          <Route path="/explore/:workspace/*" element={<WorkspaceSwitcher compact />} />
          <Route path="*" element={<WorkspaceSwitcher compact />} />
        </Routes>
        <Routes>
          <Route path="*" element={<LocationProbe />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );

  const trigger = await screen.findByRole("combobox", { name: "Workspace: Acme" });
  expect(trigger).toHaveAttribute("title", "Workspace: Acme");
  // The phone trigger is an icon-only control: visible icon, label visually hidden.
  expect(trigger.querySelector("svg")).not.toBeNull();
  expect(trigger.querySelector(".sr-only")).not.toBeNull();

  await user.click(trigger);
  await user.click(await screen.findByRole("option", { name: "Globex" }));
  await waitFor(() => expect(screen.getByTestId("loc")).toHaveTextContent("/explore/globex"));
});

test("the compact trigger falls back to the slug while the workspace list is loading", async () => {
  vi.spyOn(globalThis, "fetch").mockReturnValue(new Promise(() => {}));
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/acme"]}>
        <Routes>
          <Route path="/explore/:workspace/*" element={<WorkspaceSwitcher compact />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  expect(await screen.findByRole("combobox", { name: "Workspace: acme" })).toBeInTheDocument();
});
