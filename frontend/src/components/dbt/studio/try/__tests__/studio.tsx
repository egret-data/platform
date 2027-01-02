/** Studio on the fake, for the tests of a try. The Monaco mocks are set in each test file. */
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { vi } from "vitest";
import { TooltipProvider } from "@/components/ui/tooltip";
import StudioPage from "@/routes/dbt/StudioPage";
import { FakeDbtServer, PROJECT, WS } from "../../../__tests__/fakeDbtServer";
import { DAG_FILE, DAG_SOURCE, FakeTry } from "./fakeTry";

export const LONG = { timeout: 8000 };

export function renderStudio(setup: (fake: FakeTry) => void = () => {}) {
  const inner = new FakeDbtServer({ branch: "feat/daily-sales", extraFiles: { [DAG_FILE]: DAG_SOURCE, "dags/notes.sql": "select 1\n" } });
  const fake = new FakeTry(inner);
  setup(fake);
  fake.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/studio`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/:projectId/studio" element={<StudioPage />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
  return fake;
}

export async function openFile(path: string) {
  const tree = await screen.findByRole("tree", { name: "Project files" }, LONG);
  const parts = path.split("/");
  for (const [i, part] of parts.entries()) {
    const item = await within(tree).findByText(part, undefined, LONG);
    const row = item.closest('[role="treeitem"]');
    if (i < parts.length - 1 && row?.getAttribute("aria-expanded") === "true") continue;
    await userEvent.click(item);
  }
  await screen.findByRole("textbox", { name: `Editor dbt:///${path}` }, LONG);
}
