import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import type { FakeSheetsServer } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import SheetView from "../SheetView";

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
export const LOCKED = editState({ status: "held", holder: { user: { id: "u2", name: "Lan" }, you: false, this_client: false }, remaining_ms: 40_000, rev: 3 });

/** jsdom has no layout: every element is 900 by 400, and an observer answers at once. */
export function stubLayout() {
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } });
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
}
export function unstubLayout() {
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
}

const MINE = editState({ status: "held", holder: { user: { id: "u1", name: "Ada" }, you: true, this_client: true }, rev: 3 });

/** The edit control: `none`, a server without it; `free`, given to whoever asks; `lan`, Lan has it. A test may change it as it goes. */
export interface Control {
  who: "none" | "free" | "lan";
}

/** The workbook screen over `server`, with the picker's lists. */
export function renderWorkbook(server: FakeSheetsServer, control: Control = { who: "none" }, search = "") {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const path = new URL(String(input), "http://x").pathname;
    if (path.endsWith("/databases")) return json(200, [{ id: "db1", name: "Warehouse" }]);
    if (path.startsWith(`${WB_URL}/edit`)) {
      if (control.who === "none") return json(501, { error: "no", code: "not_implemented" });
      if (path !== `${WB_URL}/edit/start`) return json(200, control.who === "lan" ? LOCKED : editState({ rev: server.rev }));
      if (control.who === "lan") return json(409, { error: "Lan is editing this workbook.", code: "edit_locked", details: { state: LOCKED } });
      return json(200, { lease_id: "lease-1", renew_every_ms: 15_000, state: { ...MINE, rev: server.rev } });
    }
    return base(input, init);
  });
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}${search}`]}>
              <Routes>
                <Route path="/explore/:workspace/sheets/:id" element={<SheetView />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </ThemeProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

export const user = () => userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
export const pass = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

export async function pick(u: ReturnType<typeof user>, name: string, option: string) {
  await u.click(screen.getByRole("combobox", { name }));
  await u.click(await screen.findByRole("option", { name: option }));
}
