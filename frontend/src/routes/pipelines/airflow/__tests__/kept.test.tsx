/** A read that fails in the background takes nothing away; only 403 and 404 do. */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { NOW, serve, show } from "./harness";

vi.mock("@/api/client", async (orig) => ({ ...(await orig<typeof import("@/api/client")>()), apiFetch: vi.fn() }));
vi.mock("@/routes/dbt/pipelines/PipelinesListPage", () => ({ default: () => <h1>Pipelines of today</h1> }));
vi.mock("@/components/monaco/MonacoEditor", () => ({ default: ({ value }: { value: string }) => <pre>{value}</pre> }));

let fake: ReturnType<typeof serve>;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW);
  fake = serve();
});
afterEach(() => vi.useRealTimers());

const PAGE = "/pipelines/ws/airflow/env-prod/pipeline?dag=daily_sales";
const DOWN = { status: 500, code: "internal", error: "boom" };
const reread = (client: ReturnType<typeof show>["client"]) => act(() => client.refetchQueries({ type: "active" }));
const grid = () => screen.findByRole("grid", { name: /^Runs of/ });

describe("the Airflow list after a failed read", () => {
  const openDialog = async () => {
    const shown = show();
    const row = (await screen.findByText("daily_sales", { selector: "a" })).closest("tr")!;
    fireEvent.click(within(row).getByRole("button", { name: "Run now" }));
    await screen.findByRole("dialog");
    return shown;
  };

  it("keeps the page and the open dialog", async () => {
    const { client } = await openDialog();
    fake.db.failReads = DOWN;
    await reread(client);
    expect(await screen.findByRole("button", { name: "Retry", hidden: true })).toBeInTheDocument();
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(screen.queryByText("Pipelines of today")).toBeNull();
  });

  it.each([403, 404])("takes the page away on %i", async (status) => {
    const { client } = await openDialog();
    fake.db.failReads = { status, code: "gone", error: "gone" };
    await reread(client);
    expect(await screen.findByText("Pipelines of today")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("does not let an older answer replace the rows", async () => {
    const { client } = show();
    await screen.findByText("daily_sales", { selector: "a" });
    fake.db.asOf = new Date(NOW.getTime() - 60_000).toISOString();
    fake.db.pipelines[0].owner = "Someone from before";
    const before = fake.calls.length;
    await reread(client);
    await waitFor(() => expect(fake.calls.length).toBeGreaterThan(before));
    expect(screen.queryByText("Someone from before")).toBeNull();
  });
});

describe("parts of a pipeline after a failed read", () => {
  it.each([
    ["Tasks", () => screen.findByRole("link", { name: "send_report" })],
    ["Code", () => screen.findByText(/release r8/)],
  ])("%s keeps what it showed and offers to read again", async (name, shownThing) => {
    const { client } = show(`${PAGE}&tab=${name.toLowerCase()}`);
    const thing = await shownThing();
    fake.db.failReads = DOWN;
    await reread(client);
    await waitFor(() => expect(screen.getAllByRole("button", { name: "Retry" })).toHaveLength(2));
    expect(thing).toBeInTheDocument();
  });

  it.each([
    ["Tasks", () => screen.findByRole("link", { name: "send_report" })],
    ["Code", () => screen.findByText(/release r8/)],
  ])("%s goes away on 403", async (name, shownThing) => {
    const { client } = show(`${PAGE}&tab=${name.toLowerCase()}`);
    await shownThing();
    fake.db.failReads = { status: 403, code: "forbidden", error: "forbidden" };
    await reread(client);
    await waitFor(() => expect(screen.queryByRole("tab", { name: "Tasks" })).toBeNull());
  });

  it("keeps the copies of a task", async () => {
    const g = fake.grid("daily_sales");
    g.tasks = g.tasks.map((t, i) => (i === 0 ? { ...t, has_copies: true } : t));
    g.runs = g.runs.map((r) => ({ ...r, copies: { "0": 1 } }));
    fake.db.grids.daily_sales = g;
    fake.db.copies.wait_for_orders = [{ map_index: 0, state: "success" }];
    const { client } = show(PAGE);
    await grid();
    fireEvent.click(screen.getByRole("button", { name: "wait_for_orders ×1" }));
    const copy = await screen.findByRole("link", { name: "Copy 0: Success" });
    fake.db.failReads = DOWN;
    await reread(client);
    expect(await screen.findByText("The copies could not be read.")).toBeInTheDocument();
    expect(copy).toBeInTheDocument();
  });
});

describe("Run now before the environment is known", () => {
  it("names no environment", async () => {
    fake.db.environments = [];
    show(PAGE);
    fireEvent.click(await screen.findByRole("button", { name: "Run now" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("It really runs: it writes tables.");
    expect(dialog).not.toHaveTextContent(/production tables|staging tables/);
  });
});
