import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("@/components/dbt/__tests__/monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "@/components/dbt/__tests__/fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const DEV = ["dbt:read", "dbt:develop"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function setup(permissions: string[] = DEV, tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  tweak?.(server);
  server.installFetch((n, v) => vi.stubGlobal(n, v));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/pipelines/daily_sales/edit`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const ready = async () => { await screen.findByTestId("step-list", undefined, LONG); };
const validations = () => server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/pipelines/validate"));
const latestRetry = () => {
  const sent = validations().at(-1)?.body as { spec?: { steps?: { retry?: Record<string, unknown> }[] } } | undefined;
  return sent?.spec?.steps?.[0]?.retry;
};
const withRetry = (s: FakeDbtServer) =>
  s.pipelines.setYaml("name: daily_sales\nsteps:\n  - id: build\n    type: dbt.build\n    retry:\n      attempts: 2\n");

describe("Pipeline editor: retry form follow-ups", () => {
  it("clearing Retries resets live Wait and Longest wait drafts, and entering Retries again shows the defaults", async () => {
    const user = userEvent.setup();
    setup(DEV, withRetry);
    await ready();
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2 }), LONG);

    await user.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    const max = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;
    await user.clear(max);
    await user.type(max, "600");
    expect(max.value).toBe("600");

    // Set the Wait draft without moving focus off Longest wait: both drafts are live at once.
    const wait = screen.getByLabelText("Wait (seconds)") as HTMLInputElement;
    fireEvent.change(wait, { target: { value: "30" } });
    expect(wait.value).toBe("30");
    expect(max.value).toBe("600");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, delay_s: 30, backoff: "exponential", max_delay_s: 600 }), LONG);

    const retries = screen.getByLabelText("Retries") as HTMLInputElement;
    // Clearing without moving focus (no blur) leaves any unreset draft in state.
    fireEvent.change(retries, { target: { value: "" } });
    expect(wait.value).toBe("");
    await waitFor(() => {
      const sent = validations().at(-1)?.body as { spec: { steps: Record<string, unknown>[] } } | undefined;
      expect(sent).toBeTruthy();
      expect("retry" in sent!.spec.steps[0]).toBe(false);
    }, LONG);

    await user.type(retries, "1");
    expect(retries.value).toBe("1");
    expect(wait.value).toBe("60");
    fireEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    const maxAgain = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;
    expect(maxAgain.value).toBe("");
    expect(maxAgain.placeholder).toBe("60");
  });

  it("Longest wait accepts the boundaries 60 and 86400 typed digit by digit and keeps them on blur", async () => {
    // Server rule (crates/egret-dbt/src/pipeline_spec.rs check_retry): max_delay_s is
    // delay_s..=86400 (delay_s defaults to 60 and is 1..=3600).
    const user = userEvent.setup();
    setup(DEV, withRetry);
    await ready();
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2 }), LONG);
    await user.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    const max = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;

    // Lower boundary: max_delay_s equal to delay_s is accepted.
    await user.clear(max);
    await user.type(max, "60");
    expect(max.value).toBe("60");
    expect(max.getAttribute("aria-invalid")).toBe("false");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, backoff: "exponential", max_delay_s: 60 }), LONG);
    await user.tab();
    expect(max.value).toBe("60");

    // Upper boundary: 86400 is accepted.
    await user.clear(max);
    await user.type(max, "86400");
    expect(max.value).toBe("86400");
    expect(max.getAttribute("aria-invalid")).toBe("false");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, backoff: "exponential", max_delay_s: 86400 }), LONG);
    await user.tab();
    expect(max.value).toBe("86400");
  });

  it("Longest wait refuses 0 and 86401, and blur restores the last accepted value", async () => {
    // Server rule (crates/egret-dbt/src/pipeline_spec.rs check_retry): max_delay_s is
    // delay_s..=86400, so 0 is below the minimum and 86401 is above the maximum.
    const user = userEvent.setup();
    setup(DEV, withRetry);
    await ready();
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2 }), LONG);
    await user.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    const max = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;
    const msg = () => document.getElementById("f-retry-max-msg")?.textContent ?? "";

    // 0 is refused at the field, nothing is saved, and blur leaves the empty placeholder.
    await user.type(max, "0");
    expect(max.value).toBe("0");
    expect(max.getAttribute("aria-invalid")).toBe("true");
    expect(msg()).toBe("Enter a whole number from 60 to 86400.");
    await user.tab();
    expect(max.value).toBe("");
    expect(max.getAttribute("aria-invalid")).toBe("false");
    expect("max_delay_s" in (latestRetry() ?? {})).toBe(false);

    // 86401 is refused at the field; typing digit by digit commits the valid prefix 8640,
    // and 86401 is never sent. Blur shows that last accepted value.
    await user.clear(max);
    await user.type(max, "86401");
    expect(max.value).toBe("86401");
    expect(max.getAttribute("aria-invalid")).toBe("true");
    expect(msg()).toBe("Enter a whole number from 60 to 86400.");
    await user.tab();
    expect(max.value).toBe("8640");
    expect(max.getAttribute("aria-invalid")).toBe("false");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, backoff: "exponential", max_delay_s: 8640 }), LONG);
    expect(latestRetry()?.max_delay_s).not.toBe(86401);
    await new Promise((r) => setTimeout(r, 500));
    expect(latestRetry()?.max_delay_s).not.toBe(86401);
  });
});
