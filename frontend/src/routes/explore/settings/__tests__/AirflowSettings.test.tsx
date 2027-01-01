import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, test, vi } from "vitest";

import { ApiError } from "@/api/client";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import AirflowSettings from "../AirflowSettings";
import { wsInstance } from "@/routes/control-plane/airflow/__tests__/airflowMock";
import { fail, fakeApi, renderAt } from "@/routes/control-plane/airflow/__tests__/harness";

const INSTANCES = "GET /ws/sales/airflow";
const PROJECTS = "GET /ws/sales/dbt/projects";
const ENVS = "GET /ws/sales/dbt/projects/p1/environments";
const MAP = (env: string) => `PUT /ws/sales/airflow/environments/${env}`;
const MINE = "GET /me/workspaces";

const env = (id: string, name: string, deployment_type: string) => ({ id, project_id: "p1", name, deployment_type });

const base = (perms = ["dbt:environment:read", "dbt:environment:manage"]) => ({
  [MINE]: [{ id: "w1", slug: "sales", name: "Sales", status: "active", features: ["dbt"], permissions: perms }],
  [PROJECTS]: [{ id: "p1", name: "shop" }],
  [ENVS]: [env("e1", "production", "production"), env("e2", "staging", "staging")],
  [INSTANCES]: {
    instances: [
      wsInstance({ environments: [{ environment_id: "e1", project_id: "p1" }] }),
      wsInstance({ id: "i2", name: "sales-dev", tier: "non_production", state: "stopped" }),
    ],
  },
});
const show = (perms?: string[]) => renderAt("/explore/sales/settings/airflow", "/explore/:workspace/settings/airflow", <AirflowSettings />, perms ?? []);
const row = async (name: string) => (await screen.findByText(name)).closest("tr")!;
const select = (name: string) => screen.findByRole("combobox", { name: `Airflow of ${name}` });

afterEach(() => vi.restoreAllMocks());

describe("workspace Airflow section", () => {
  test("shows each environment with its instance and status", async () => {
    fakeApi(base());
    show();
    expect(await select("shop / production")).toHaveTextContent("sales-prod");
    expect(within(await row("shop / production")).getByText("Running")).toBeInTheDocument();
    expect(await select("shop / staging")).toHaveTextContent("Not connected");
  });

  test("offers only the instance of the fitting tier", async () => {
    fakeApi(base());
    show();
    await userEvent.click(await select("shop / staging"));
    expect((await screen.findAllByRole("option")).map((o) => o.textContent)).toEqual(["Not connected", "sales-dev"]);
  });

  test("connects and disconnects", async () => {
    const api = fakeApi({ ...base(), [MAP("e1")]: undefined, [MAP("e2")]: undefined });
    show();
    await userEvent.click(await select("shop / staging"));
    await userEvent.click(await screen.findByRole("option", { name: "sales-dev" }));
    await waitFor(() => expect(api.count(MAP("e2"))).toBe(1));
    expect(api.calls.find((c) => c.key === MAP("e2"))!.body).toEqual({ instance_id: "i2" });
    await userEvent.click(await select("shop / production"));
    await userEvent.click(await screen.findByRole("option", { name: "Not connected" }));
    await waitFor(() => expect(api.count(MAP("e1"))).toBe(1));
    expect(api.calls.find((c) => c.key === MAP("e1"))!.body).toEqual({ instance_id: null });
  });

  test("a refused change says why, in the server's words", async () => {
    fakeApi({ ...base(), [MAP("e2")]: fail(409, "airflow_tier_mismatch", "That instance is for production.") });
    show();
    await userEvent.click(await select("shop / staging"));
    await userEvent.click(await screen.findByRole("option", { name: "sales-dev" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("That instance is for production.");
  });

  test("without dbt:environment:manage it is read only", async () => {
    fakeApi(base(["dbt:environment:read"]));
    show();
    expect(within(await row("shop / production")).getByText("sales-prod")).toBeInTheDocument();
    expect(within(await row("shop / staging")).getByText("Not connected")).toBeInTheDocument();
    expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
  });

  test("no instance: ask an administrator", async () => {
    fakeApi({ ...base(), [INSTANCES]: { instances: [] } });
    show();
    expect(await screen.findByText("No Airflow instance yet")).toBeInTheDocument();
    expect(screen.getByText("Ask an administrator to create one.")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Create one in Control Plane" })).not.toBeInTheDocument();
  });

  test("no instance: someone who manages Airflow gets the link", async () => {
    fakeApi({ ...base(), [INSTANCES]: { instances: [] } });
    show(["airflow:read", "airflow:manage"]);
    expect(await screen.findByRole("link", { name: "Create one in Control Plane" })).toHaveAttribute("href", "/control-plane/airflow");
  });

  test("a failed read of the environments is not shown as none", async () => {
    fakeApi({ ...base(), [ENVS]: fail(500, "internal", "boom") });
    show();
    expect(await screen.findByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(screen.queryByText("No environments yet")).not.toBeInTheDocument();
  });

  test("a refused read shows the refusal", async () => {
    fakeApi({ ...base(), [INSTANCES]: fail(403, "forbidden", "forbidden") });
    show();
    expect(await screen.findByText("You don't have access to this section.")).toBeInTheDocument();
  });
});

test("a mapped environment that cannot be changed or deleted says the way out", () => {
  const error = new ApiError(409, "This environment uses an Airflow instance.", "airflow_environment_mapped");
  expect(dbtErrorMessage(error, "x")).toBe(
    'This environment uses an Airflow instance. Set it to "Not connected" in Workspace settings → Airflow, then try again.',
  );
});
