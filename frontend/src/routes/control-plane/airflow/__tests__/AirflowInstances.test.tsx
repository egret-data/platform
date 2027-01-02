import { ApiError } from "@/api/client";
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, test, vi } from "vitest";

import type { AirflowMissing, AirflowPhase, AirflowTier } from "@/api/generated/model";
import AirflowInstances from "../AirflowInstances";
import { instance, options, workspace } from "./airflowMock";
import { ALL, fail, fakeApi, renderAt } from "./harness";

const LIST = "GET /control-plane/airflow/instances";
const OPTS = "GET /control-plane/airflow/options";
const CREATE = "POST /control-plane/airflow/instances";
const WS = "GET /admin/workspaces";

const base = () => ({
  [LIST]: { instances: [instance(), instance({ id: "i2", name: "sales-dev", tier: "non_production", phase: "stopped" })] },
  [OPTS]: options(),
  [WS]: [workspace("w1", "Sales"), workspace("w2", "Marketing")],
});
const show = (perms = ALL) => renderAt("/control-plane/airflow", "/control-plane/airflow", <AirflowInstances />, perms);

afterEach(() => vi.restoreAllMocks());

describe("list", () => {
  test("shows name, workspace, tier, status, version and age", async () => {
    fakeApi(base());
    show();
    const row = (await screen.findByRole("link", { name: "sales-prod" })).closest("tr")!;
    expect(screen.getByRole("link", { name: "sales-prod" })).toHaveAttribute("href", "/control-plane/airflow/i1");
    for (const text of ["Sales", "Production", "3.4.1"]) expect(within(row).getByText(text)).toBeInTheDocument();
    // jsdom has no breakpoints, so both copies of the status are here: under the name and in its column.
    expect(within(row).getAllByText("Running")).toHaveLength(2);
    expect(within(screen.getByRole("link", { name: "sales-dev" }).closest("tr")!).getAllByText("Stopped")).toHaveLength(2);
  });

  test("a deleted workspace shows its kept name", async () => {
    fakeApi({ ...base(), [LIST]: { instances: [instance({ workspace_id: null, workspace_name: "Gone Co" })] } });
    show();
    expect(await screen.findByText("Gone Co")).toBeInTheDocument();
  });

  test("an error is not shown as empty, and Retry reads again", async () => {
    const api = fakeApi({ ...base(), [LIST]: fail(500, "internal", "boom") });
    show();
    const retry = await screen.findByRole("button", { name: "Retry" });
    expect(screen.queryByText("No Airflow instance yet")).not.toBeInTheDocument();
    api.routes[LIST] = { instances: [instance()] };
    await userEvent.click(retry);
    expect(await screen.findByRole("link", { name: "sales-prod" })).toBeInTheDocument();
  });

  test("empty offers to create one, and says nothing about memory size", async () => {
    fakeApi({ ...base(), [LIST]: { instances: [] } });
    show();
    expect(await screen.findByText("No Airflow instance yet")).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Create instance" })).toBeEnabled();
    expect(screen.queryByText(/GB/)).not.toBeInTheDocument();
  });

  test("without airflow:manage there is no create button", async () => {
    fakeApi(base());
    show(["airflow:read"]);
    await screen.findByRole("link", { name: "sales-prod" });
    expect(screen.queryByRole("button", { name: "Create instance" })).not.toBeInTheDocument();
  });

  test("not configured names the Helm values and has no create button", async () => {
    fakeApi({ ...base(), [LIST]: { instances: [] }, [OPTS]: options({ configured: false, missing: ["enabled", "database_egress"], namespaces: [] }) });
    show();
    expect(await screen.findByText("airflow.enabled")).toBeInTheDocument();
    expect(screen.getByText("airflow.database.egress")).toBeInTheDocument();
    expect(screen.queryByText("airflow.image")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Create instance" })).not.toBeInTheDocument();
  });

  test("a refused read shows the refusal, not a list", async () => {
    fakeApi({ ...base(), [LIST]: fail(403, "forbidden", "forbidden") });
    show();
    expect(await screen.findByRole("heading", { name: /access|permission|forbidden/i })).toBeInTheDocument();
  });
});

async function openCreate() {
  await userEvent.click(await screen.findByRole("button", { name: "Create instance" }));
  const dialog = await screen.findByRole("dialog");
  await waitFor(() => expect(within(dialog).getByRole("combobox", { name: "Workspace" })).toHaveTextContent(/Marketing|Sales/));
  return dialog;
}

async function pick(dialog: HTMLElement, label: string, option: string) {
  await userEvent.click(within(dialog).getByRole("combobox", { name: label }));
  await userEvent.click(await screen.findByRole("option", { name: option }));
}

describe("create", () => {
  test("sends name, workspace, tier, namespace and task limit", async () => {
    const api = fakeApi({ ...base(), [CREATE]: instance({ id: "i9", phase: "waiting" }) });
    show();
    const dialog = await openCreate();
    await pick(dialog, "Workspace", "Marketing");
    await pick(dialog, "Namespace", "airflow-5");
    const tasks = within(dialog).getByRole("spinbutton", { name: "Tasks at the same time" });
    await userEvent.clear(tasks);
    await userEvent.type(tasks, "7");
    await userEvent.click(within(dialog).getByRole("button", { name: "Create instance" }));
    await waitFor(() => expect(api.count(CREATE)).toBe(1));
    expect(api.calls.find((c) => c.key === CREATE)!.body).toEqual({ name: "marketing-prod", workspace_id: "w2", tier: "production", namespace: "airflow-5", max_task_pods: 7 });
    expect(await screen.findByText("elsewhere")).toBeInTheDocument();
  });

  test("a taken tier is refused before sending", async () => {
    const api = fakeApi(base());
    show();
    const dialog = await openCreate();
    await pick(dialog, "Workspace", "Sales");
    expect(within(dialog).getByText("Sales already has a production instance.")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Create instance" })).toBeDisabled();
    expect(api.count(CREATE)).toBe(0);
  });

  test.each([
    ["0", false],
    ["1", true],
    ["20", true],
    ["21", false],
    ["2.5", false],
  ])("tasks at the same time %s is accepted: %s", async (value, ok) => {
    fakeApi(base());
    show();
    const dialog = await openCreate();
    await pick(dialog, "Workspace", "Marketing");
    const tasks = within(dialog).getByRole("spinbutton", { name: "Tasks at the same time" });
    await userEvent.clear(tasks);
    await userEvent.type(tasks, value);
    const button = within(dialog).getByRole("button", { name: "Create instance" });
    if (ok) expect(button).toBeEnabled();
    else expect(button).toBeDisabled();
  });

  test.each([
    ["airflow_tier_exists", "Used for"],
    ["airflow_namespace_in_use", "Namespace"],
    ["airflow_name_in_use", "Name"],
  ])("the server's 409 %s is shown at %s and clears nothing", async (code, field) => {
    fakeApi({ ...base(), [CREATE]: fail(409, code, `server says ${code}`) });
    show();
    const dialog = await openCreate();
    await pick(dialog, "Workspace", "Marketing");
    await userEvent.click(within(dialog).getByRole("button", { name: "Create instance" }));
    const message = await within(dialog).findByText(`server says ${code}`);
    expect(message.closest("[data-field]")).toHaveAttribute("data-field", field);
    expect(within(dialog).getByRole("combobox", { name: "Workspace" })).toHaveTextContent("Marketing");
  });

  test.each([
    ["name", "Name", "is already reserved"],
    ["max_task_pods", "Tasks at the same time", "must be between 1 and 10"],
    ["namespace", "Namespace", "is not a valid name"],
    ["tier", "Used for", "is not a known tier"],
  ])("the server's invalid %s is shown at %s", async (name, field, words) => {
    const refuse = () => {
      throw new ApiError(400, `invalid input: ${name}: ${words}`, undefined, { details: { field: name } });
    };
    fakeApi({ ...base(), [CREATE]: refuse });
    show();
    const dialog = await openCreate();
    await pick(dialog, "Workspace", "Marketing");
    await userEvent.click(within(dialog).getByRole("button", { name: "Create instance" }));
    const message = await within(dialog).findByText(words[0].toUpperCase() + words.slice(1));
    expect(message.closest("[data-field]")).toHaveAttribute("data-field", field);
    expect(within(dialog).getAllByRole("alert")).toHaveLength(1);
  });

  test("an invalid field the dialog does not have is said under the form", async () => {
    fakeApi({
      ...base(),
      [CREATE]: () => {
        throw new ApiError(400, "invalid input: other: is wrong", undefined, { details: { field: "other" } });
      },
    });
    show();
    const dialog = await openCreate();
    await pick(dialog, "Workspace", "Marketing");
    await userEvent.click(within(dialog).getByRole("button", { name: "Create instance" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("invalid input: other: is wrong");
  });

  test("no free namespace names the Helm value", async () => {
    fakeApi({ ...base(), [OPTS]: options({ namespaces: [] }) });
    show();
    const dialog = await openCreate();
    expect(within(dialog).getByText("airflow.namespaces")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Create instance" })).toBeDisabled();
  });
});

test("an unknown phase, tier or missing value does not break the list", async () => {
  fakeApi({
    ...base(),
    [LIST]: { instances: [instance({ phase: "paused" as AirflowPhase, tier: "sandbox" as AirflowTier })] },
    "GET /control-plane/airflow/options": options({ configured: false, missing: ["proxy" as AirflowMissing] }),
  });
  show();
  const row = (await screen.findByRole("link", { name: "sales-prod" })).closest("tr")!;
  // Both copies of the status: under the name and in its column.
  expect(within(row).getAllByText("Unknown")).toHaveLength(3);
  expect(await screen.findByText("proxy")).toBeInTheDocument();
});

// CI does not run the Playwright spec, so the classes that keep one status per width are checked here.
test("only one of the two status copies shows at each width", async () => {
  fakeApi(base());
  show();
  const row = (await screen.findByRole("link", { name: "sales-prod" })).closest("tr")!;
  const [underName, inColumn] = within(row).getAllByText("Running");
  expect(underName.closest(".sm\\:hidden")).not.toBeNull();
  expect(underName.closest("td")).not.toHaveClass("hidden");
  expect(inColumn.closest("td")).toHaveClass("hidden", "sm:table-cell");
  expect(inColumn.closest(".sm\\:hidden")).toBeNull();
  expect(screen.getByRole("columnheader", { name: "Status" })).toHaveClass("hidden", "sm:table-cell");
});
