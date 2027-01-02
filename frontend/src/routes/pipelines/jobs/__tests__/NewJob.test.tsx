import { useEffect } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation, useNavigate } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import ScheduledJobRoutes from "../ScheduledJobRoutes";
import { defaultOptions, FakeJobsServer, OTHER_PROJECT, PROJECT, WS } from "./fakeJobs";

vi.setConfig({ testTimeout: 20000 });
const LONG = { timeout: 5000 };
let server: FakeJobsServer;
let offline = false;
let where = "";
let back: () => void = () => {};

afterEach(() => { cleanup(); vi.unstubAllGlobals(); offline = false; });

function Spy() {
  const location = useLocation();
  const navigate = useNavigate();
  useEffect(() => {
    where = location.pathname;
    back = () => void navigate(-1);
  });
  return null;
}

function setup(tweak?: (s: FakeJobsServer) => void, search = `?project=${PROJECT}`) {
  server = new FakeJobsServer();
  tweak?.(server);
  vi.stubGlobal("fetch", vi.fn(async (input: string, init: RequestInit = {}) => {
    const method = (init.method ?? "GET").toUpperCase();
    const r = server.handle(method, String(input), init.body ? JSON.parse(String(init.body)) : undefined);
    if (offline && String(input).endsWith("scheduled-job-changes")) throw new TypeError("Failed to fetch");
    return new Response(JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
  }));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/pipelines/${WS}`, `/pipelines/${WS}/jobs/new${search}`]} initialIndex={1}>
          <Routes>
            <Route path="/pipelines/:workspace" element={<p>the list</p>} />
            <Route path="/pipelines/:workspace/jobs/*" element={<ScheduledJobRoutes />} />
          </Routes>
          <Spy />
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
  return client;
}

const nameBox = () => screen.findByRole("textbox", { name: "Name" }, LONG) as Promise<HTMLInputElement>;
const buildBox = () => screen.getByRole("textbox", { name: "What to build" }) as HTMLInputElement;
const create = () => screen.getByRole("button", { name: "Create pull request" });
const text = () => document.body.textContent ?? "";
const sees = (part: string) => waitFor(() => expect(text()).toContain(part), LONG);
async function fill(name = "weekly_products", selector = "dim_products+") {
  await userEvent.type(await nameBox(), name);
  await userEvent.type(buildBox(), selector);
}
const requestIds = () => server.creates().map((c) => (c.body as { request_id: string }).request_id);
const lastBody = () => server.creates().at(-1)!.body as Record<string, unknown>;

describe("the options of the form", () => {
  it("shows the sentence instead of a form when Airflow is not available", async () => {
    setup((s) => { s.options = { ...defaultOptions(), available: false, refusal: { code: "airflow_not_available", message: "Airflow is not switched on for this Egret." } }; });
    await sees("Airflow is not switched on for this Egret.");
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("works without an environment and says the job starts later", async () => {
    setup((s) => { s.options = { ...defaultOptions(), environments: [] }; s.optionsByProject = {}; });
    await nameBox();
    expect(text()).toContain("This project does not run on Airflow yet. The job starts after an administrator connects it.");
  });

  it("says before the first field that the token may not write", async () => {
    setup((s) => { s.options = { ...defaultOptions(), can_write_files: false }; });
    const name = await nameBox();
    const warning = screen.getByText("The git token may not write files. An administrator can replace it in the project's settings.");
    expect(warning.compareDocumentPosition(name) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("draws no Studio button, and no create button where there are no pull requests", async () => {
    setup((s) => { s.options = { ...defaultOptions(), pull_requests: false }; });
    await nameBox();
    expect(screen.queryByRole("button", { name: "Create pull request" })).toBeNull();
    expect(screen.queryByRole("button", { name: /Studio|Python/ })).toBeNull();
    expect(text()).toContain("no connected git host");
  });

  it("hides Project while only one is mapped", async () => {
    setup();
    await nameBox();
    expect(screen.queryByRole("combobox", { name: "Project" })).toBeNull();
  });

  it("offers Project when more than one is mapped, and keeps what was typed", async () => {
    setup((s) => { s.optionsByProject = {}; });
    await fill();
    const project = await screen.findByRole("combobox", { name: "Project" }, LONG);
    await userEvent.click(project);
    await userEvent.click(await screen.findByRole("option", { name: "finance" }));
    await waitFor(() => expect(server.renders().at(-1)!.path).toContain(OTHER_PROJECT), LONG);
    expect((await nameBox()).value).toBe("weekly_products");
    expect(buildBox().value).toBe("dim_products+");
  });
});

describe("the fields", () => {
  it("loses no letter and no focus while answers arrive", async () => {
    setup();
    const name = await nameBox();
    await userEvent.type(name, "weekly_products", { delay: 60 });
    expect(document.activeElement).toBe(name);
    expect(name.value).toBe("weekly_products");
  });

  it("shows no issue before a field is left", async () => {
    setup();
    const name = await nameBox();
    await userEvent.type(name, "W");
    await waitFor(() => expect(server.renders().length).toBeGreaterThan(0), LONG);
    await new Promise((r) => setTimeout(r, 100));
    expect(text()).not.toContain("Use a-z");
    await userEvent.tab();
    await sees("Use a-z, 0-9 and _");
    expect(name.getAttribute("aria-invalid")).toBe("true");
    const message = document.getElementById(name.getAttribute("aria-describedby")!)!;
    expect(message.textContent).toContain("Use a-z");
  });

  it("on the button shows every issue, goes to the first and sends nothing", async () => {
    setup();
    await nameBox();
    await waitFor(() => expect(server.renders().length).toBeGreaterThan(0), LONG);
    await userEvent.click(create());
    await sees("Enter a name.");
    expect(text()).toContain("Enter what to build, or choose All models.");
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "Name" })), LONG);
    expect(server.creates()).toHaveLength(0);
  });

  it("shows an issue of a field it does not know above the button", async () => {
    setup((s) => { s.createReplies = [{ status: 422, body: { error: "the job is not valid", code: "scheduled_job_invalid", details: { issues: [{ field: "pool", code: "x", entry: null, message: "the pool is full" }] } } }]; });
    await fill();
    await userEvent.click(create());
    await sees("The pool is full.");
  });

  it("says at What to build that a path cannot be checked", async () => {
    setup((s) => { s.pathNotPlaced = true; });
    await nameBox();
    await userEvent.type(buildBox(), "path:models/marts");
    await userEvent.tab();
    await sees("The manifest does not say which package is your project, so a path cannot be checked. Write a model's name or a tag.");
    expect(buildBox().getAttribute("aria-invalid")).toBe("true");
    expect(buildBox()).toHaveAccessibleDescription(/Write a model's name or a tag\./);
  });

  it("counts the models under What to build", async () => {
    setup();
    await nameBox();
    await userEvent.type(buildBox(), "dim_products+");
    await sees("2 models: dim_products, product_sales");
  });

  it("warns when nothing matches and leaves the button on", async () => {
    setup();
    await nameBox();
    await userEvent.type(buildBox(), "nothing_here");
    await sees("No model matches.");
    expect((create() as HTMLButtonElement).disabled).toBe(false);
  });

  it("says why it cannot count without a release", async () => {
    setup((s) => { s.noManifest = true; });
    await nameBox();
    await userEvent.type(buildBox(), "dim_products");
    await sees("Cannot count yet: this project has no release.");
  });

  it("asks before all models, and can be taken back", async () => {
    setup();
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "All models" }));
    const dialog = await screen.findByRole("alertdialog", undefined, LONG);
    expect(dialog.textContent).toContain("Build all 5 models?");
    expect(dialog.textContent).toContain("Seeds and snapshots are built too.");
    await userEvent.click(within(dialog).getByRole("button", { name: "Build all" }));
    expect(screen.queryByRole("textbox", { name: "What to build" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Choose models instead" }));
    expect(buildBox().value).toBe("dim_products+");
  });

  it("says under the box how to write a selection", async () => {
    setup();
    await nameBox();
    expect(buildBox()).toHaveAccessibleDescription(
      "A model's name, a folder or a tag. Add + to build what depends on it. For example: stg_orders+ or tag:daily",
    );
  });

  it("says the next run in the job's zone and moves it with the zone", async () => {
    setup((s) => { s.clockChanges = true; });
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Change time zone" }));
    await userEvent.click(screen.getByRole("combobox", { name: "Time zone" }));
    await userEvent.click(await screen.findByRole("option", { name: "Asia/Tokyo" }));
    await sees("Next: Sunday, Jan 3, 06:00, if it is deployed by then");
    await waitFor(() => expect((server.renders().at(-1)!.body as { values: { timezone: string } }).values.timezone).toBe("Asia/Tokyo"), LONG);
    expect(text()).toContain("On the night the clock changes");
    expect(text()).toContain("Runs on staging and on production");
    await waitFor(() => expect((server.renders().at(-1)!.body as { values: { cron: string } }).values.cron).toBe("0 6 * * *"), LONG);
  });

  it("offers a cron expression and shows its issue", async () => {
    setup();
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Write a cron expression" }));
    const cron = screen.getByRole("textbox", { name: "When" });
    await userEvent.clear(cron);
    await userEvent.type(cron, "0 7 * * MON");
    await userEvent.tab();
    await sees("Use digits, *, comma, - and / only.");
  });

  it("opens More for Leave out", async () => {
    setup();
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "More" }));
    await userEvent.type(screen.getByRole("textbox", { name: "Leave out" }), "stg_orders");
    await userEvent.click(create());
    await waitFor(() => expect(server.creates()).toHaveLength(1), LONG);
    expect(lastBody()).toMatchObject({ values: { exclude: "stg_orders" } });
  });
});

describe("who is told", () => {
  it("sends me by default", async () => {
    setup();
    await fill();
    await userEvent.click(create());
    await waitFor(() => expect(server.creates()).toHaveLength(1), LONG);
    expect(lastBody()).toMatchObject({ action: "create", name: "weekly_products", file_sha: null, change_request: null, tell: { kind: "person", user_id: "u1" } });
  });

  it("finds a person by name", async () => {
    setup();
    await fill();
    await userEvent.click(screen.getByRole("combobox", { name: "Who to tell" }));
    await userEvent.click(await screen.findByRole("option", { name: "Tell someone else" }));
    await userEvent.type(screen.getByRole("textbox", { name: "Search by name" }), "min");
    await userEvent.click(await screen.findByRole("button", { name: "Minh Tran" }, LONG));
    await userEvent.click(create());
    await waitFor(() => expect(server.creates()).toHaveLength(1), LONG);
    expect(lastBody()).toMatchObject({ tell: { kind: "person", user_id: "u2" } });
  });

  it("asks for the Slack channel before it sends", async () => {
    setup();
    await fill();
    await userEvent.click(screen.getByRole("combobox", { name: "Who to tell" }));
    await userEvent.click(await screen.findByRole("option", { name: "Tell a Slack channel" }));
    await userEvent.click(create());
    await sees("Enter the channel.");
    expect(server.creates()).toHaveLength(0);
    await userEvent.type(screen.getByRole("textbox", { name: "Channel" }), "#data");
    await userEvent.click(create());
    await waitFor(() => expect(server.creates()).toHaveLength(1), LONG);
    expect(lastBody()).toMatchObject({ tell: { kind: "slack", channel: "#data" } });
  });

  it("is off with its reason when not allowed, and nothing is sent for it", async () => {
    setup((s) => { s.options = { ...defaultOptions(), tell: { allowed: false, refusal: { code: "missing_permission", message: "you need alert:manage to be told" }, slack: false, people: [{ id: "u1", display_name: "Hoa Le" }] } }; });
    await fill();
    expect((screen.getByRole("combobox", { name: "Who to tell" }) as HTMLButtonElement).disabled).toBe(true);
    expect(text()).toContain("You need alert:manage to be told.");
    await userEvent.click(create());
    await waitFor(() => expect(server.creates()).toHaveLength(1), LONG);
    expect("tell" in lastBody()).toBe(false);
  });
});

describe("create pull request", () => {
  it("opens the change, and Back does not lead to the form", async () => {
    setup();
    await fill();
    await userEvent.click(create());
    await waitFor(() => expect(where).toContain(`/jobs/changes/${PROJECT}/`), LONG);
    expect(where.endsWith(requestIds()[0])).toBe(true);
    back();
    await waitFor(() => expect(where).toBe(`/pipelines/${WS}`), LONG);
  });

  it("sends once for two clicks", async () => {
    setup();
    await fill();
    await userEvent.dblClick(create());
    await waitFor(() => expect(where).toContain("/jobs/changes/"), LONG);
    expect(server.creates()).toHaveLength(1);
  });

  it("sends once when the form is submitted twice before it draws again", async () => {
    setup();
    await fill();
    const form = create().closest("form")!;
    act(() => { fireEvent.submit(form); fireEvent.submit(form); });
    await waitFor(() => expect(where).toContain("/jobs/changes/"), LONG);
    expect(server.creates()).toHaveLength(1);
  });

  it("sends the same id again after an answer that did not come", async () => {
    setup();
    await fill();
    offline = true;
    await userEvent.click(create());
    await sees("Could not reach the server.");
    offline = false;
    await userEvent.click(create());
    await waitFor(() => expect(where).toContain("/jobs/changes/"), LONG);
    expect(requestIds()).toHaveLength(2);
    expect(new Set(requestIds()).size).toBe(1);
    expect((where.split("/").pop())).toBe(requestIds()[0]);
  });

  it("takes a new id after a refusal, and loses nothing typed", async () => {
    setup((s) => { s.createReplies = [{ status: 409, body: { error: "the repository changed, try again", code: "repository_changed", details: null } }]; });
    await fill();
    await userEvent.click(create());
    await sees("The repository changed, try again.");
    expect((await nameBox()).value).toBe("weekly_products");
    await userEvent.click(create());
    await waitFor(() => expect(server.creates()).toHaveLength(2), LONG);
    expect(new Set(requestIds()).size).toBe(2);
  });

  it("says at the name that it exists, with its pull request", async () => {
    setup((s) => { s.createReplies = [{ status: 409, body: { error: "A pipeline with this name exists.", code: "scheduled_job_exists", details: { where: "change", change_request: { number: 31, title: "t", status: "open", branch: "b", url: null }, project: null } } }]; });
    await fill();
    await userEvent.click(create());
    await sees("A pipeline with this name exists.");
    const link = screen.getByRole("link", { name: "Pull request #31" });
    expect(link.getAttribute("href")).toBe(`/pipelines/${WS}/changes/${PROJECT}/31`);
    const name = await nameBox();
    expect(name.getAttribute("aria-invalid")).toBe("true");
    await waitFor(() => expect(document.activeElement).toBe(name), LONG);
    await userEvent.type(name, "_2");
    expect(text()).not.toContain("A pipeline with this name exists.");
  });

  it("puts the server's issues at their fields", async () => {
    setup((s) => { s.createReplies = [{ status: 422, body: { error: "the job is not valid", code: "scheduled_job_invalid", details: { issues: [{ field: "select", code: "folder_or_package", entry: "dim", message: "this is also a folder" }] } } }]; });
    await fill();
    await userEvent.click(create());
    await sees("This is also a folder.");
    expect(buildBox().getAttribute("aria-invalid")).toBe("true");
  });

  it("keeps the form when rights or Airflow go while it is open", async () => {
    const client = setup();
    await fill();
    server.options = { ...defaultOptions(), available: false, refusal: { code: "airflow_not_available", message: "Airflow is not switched on for this Egret." } };
    await client.invalidateQueries();
    await sees("Airflow is not switched on for this Egret.");
    expect((await nameBox()).value).toBe("weekly_products");
  });

  it("cancels at once when nothing was typed", async () => {
    setup();
    await nameBox();
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(where).toBe(`/pipelines/${WS}`);
  });

  it("asks before it drops what was typed", async () => {
    setup();
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    const dialog = await screen.findByRole("alertdialog", undefined, LONG);
    expect(where).toContain("/jobs/new");
    await userEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    expect(where).toBe(`/pipelines/${WS}`);
  });
});

describe("the file", () => {
  const card = () => screen.getByTestId("written-file");

  it("shows the server's text with its path", async () => {
    setup();
    await fill();
    await waitFor(() => expect(card().textContent).toContain(`dag_id="weekly_products"`), LONG);
    expect(card().textContent).toContain("dags/weekly_products.py");
    expect(card().textContent).toContain("Written for you");
    expect(text()).toContain("This file is the only copy of the job.");
  });

  it("keeps the last good text, grey, while the form has issues", async () => {
    setup();
    await fill();
    await waitFor(() => expect(card().textContent).toContain(`dag_id="weekly_products"`), LONG);
    await userEvent.type(await nameBox(), "X");
    await waitFor(() => expect(card().textContent).toContain("Finish the form to see the file"), LONG);
    expect(card().textContent).toContain(`dag_id="weekly_products"`);
    expect(card().querySelector("pre")!.getAttribute("data-stale")).toBe("true");
  });

  it("says in the file's place why there is no file yet", async () => {
    setup();
    await nameBox();
    await waitFor(() => expect(card().textContent).toContain("Finish the form to see the file"), LONG);
    expect(card().querySelector("pre")).toBeNull();
    expect(card().textContent).not.toContain("Written for you");
    expect(card().textContent).not.toContain("job.py");
  });

  it("never lets an older answer replace a newer one", async () => {
    setup();
    const plain = globalThis.fetch;
    let release: () => void = () => {};
    let held = false;
    vi.stubGlobal("fetch", vi.fn(async (input: string, init?: RequestInit) => {
      const response = await plain(input, init);
      if (!held && String(init?.body).includes(`"name":"first"`)) {
        held = true;
        await new Promise<void>((r) => { release = r; });
      }
      return response;
    }));
    await fill("first");
    await waitFor(() => expect(held).toBe(true), LONG);
    await userEvent.type(await nameBox(), "_second");
    await waitFor(() => expect(card().textContent).toContain(`dag_id="first_second"`), LONG);
    release();
    await new Promise((r) => setTimeout(r, 100));
    expect(card().textContent).toContain(`dag_id="first_second"`);
    expect(card().textContent).not.toContain(`dag_id="first"\n`);
  });
});
