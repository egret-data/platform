import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router-dom";
import { afterEach, describe, expect, test, vi } from "vitest";

import EngineDetail from "@/routes/control-plane/EngineDetail";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import {
  ADMIN,
  CATALOGS,
  EXTERNAL_ENGINE,
  Harness,
  LocationProbe,
  MODELLED_PLUGINS,
  PROFILES,
  stubFetch,
  userWith,
} from "./externalEngineFixtures";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const BOUND_PROFILES = PROFILES.map((p) =>
  p.id === 11 ? { ...p, engines: [{ id: "x1", name: "legacy-trino", status: "running" }] } : p,
);

const DECLARED_CATALOGS = CATALOGS.map((c) =>
  c.id === "c1"
    ? {
        ...c,
        engines: [
          {
            engineId: "x1",
            engineName: "legacy-trino",
            engineType: "trino",
            applyStatus: "declared",
            isPrimary: false,
            createdAt: "2026-01-02T00:00:00Z",
          },
        ],
      }
    : c,
);

const PLUGIN_CONFIG = {
  serviceName: "trino-main",
  downloadUrl: "https://egret.example.com/ranger/service/plugins/policies/download/trino-main",
  authMode: "engine-credential",
  rangerPluginVersion: "2.5.0",
  rangerPluginVersionModelled: true,
  warnings: ["egret answers on an in-cluster address; set [catalog] public_url."],
  assumptions: ["The plugin polls every 30 seconds."],
  adminMustSupply: ["The engine's Ranger credential (shown once, at registration or rotation)."],
  files: [
    { name: "access-control.properties", content: "access-control.name=ranger\n" },
    { name: "ranger-trino-security.xml", content: "<configuration/>\n" },
  ],
  // Not part of the contract: a page that rendered unknown fields would leak it.
  bearerToken: "tok-must-never-render",
};

function routes(over: Record<string, unknown> = {}) {
  return {
    "GET /api/control-plane/engines/x1": { body: EXTERNAL_ENGINE },
    "GET /api/control-plane/policies/services": { body: BOUND_PROFILES },
    "GET /api/control-plane/catalogs": { body: DECLARED_CATALOGS },
    "GET /api/control-plane/engines/x1/ranger-plugin-config": { body: PLUGIN_CONFIG },
    "GET /api/control-plane/engines/modelled-ranger-plugins": { body: MODELLED_PLUGINS },
    ...over,
  } as Parameters<typeof stubFetch>[0];
}

function renderDetail(me = ADMIN, entry = "/control-plane/engines/x1") {
  return render(
    <Harness me={me} entry={entry}>
      <Routes>
        <Route path="/control-plane/engines/:id" element={<EngineDetail />} />
        <Route path="/control-plane/engines" element={<LocationProbe />} />
      </Routes>
    </Harness>,
  );
}

describe("EngineDetail for an external engine", () => {
  test("shows the External chip, the address, the version and the bound enforcement point, and offers no provisioning tabs or actions", async () => {
    stubFetch(routes());
    renderDetail();

    expect(await screen.findByRole("heading", { name: "legacy-trino", level: 1 })).toBeInTheDocument();
    const tabs = screen.getAllByRole("tab").map((t) => t.textContent);
    expect(tabs).toEqual(["Overview", "Catalogs", "Plugin config", "Settings"]);
    for (const hidden of ["Monitor", "Workspaces"]) {
      expect(screen.queryByRole("tab", { name: hidden })).not.toBeInTheDocument();
    }
    expect(screen.getByText("External")).toBeInTheDocument();
    expect(screen.getByText("trino.corp.example:8080")).toBeInTheDocument();
    expect(screen.getByText("2.5.0")).toBeInTheDocument();
    expect(await screen.findByRole("link", { name: "trino-main" })).toHaveAttribute(
      "href",
      "/governance/engines/profiles/trino-main",
    );
    // Lifecycle routes refuse an external engine with 409, so none is offered.
    for (const name of [/restart/i, /rotate secrets/i, /logs/i, /terminal/i]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
    // The one rotation that applies: its Ranger credential (egret's row only).
    expect(screen.getByRole("button", { name: "Rotate credential" })).toBeInTheDocument();
    // A provisioned engine polls its cluster; an external one has nothing to poll.
    expect(screen.queryByText(/pods/i)).not.toBeInTheDocument();
  });

  // #4a EP12: the two engine pages link to each other.
  test("offers Open in Engine & policy to a policy:read holder, and not without it", async () => {
    stubFetch(routes());
    renderDetail(userWith("engine:read", "policy:read"));
    expect(await screen.findByRole("link", { name: "Open in Engine & policy" })).toHaveAttribute(
      "href",
      "/governance/engines/x1",
    );
    cleanup();
    stubFetch(routes());
    renderDetail(userWith("engine:read"));
    expect(await screen.findByRole("heading", { name: "legacy-trino", level: 1 })).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Open in Engine & policy" })).not.toBeInTheDocument();
  });

  test("an unmodelled (type, version) pair says migrations into the bound enforcement point will be refused", async () => {
    stubFetch(
      routes({
        "GET /api/control-plane/engines/x1": {
          body: { ...EXTERNAL_ENGINE, rangerPluginVersion: "2.6.0", rangerPluginVersionModelled: false },
        },
      }),
    );
    renderDetail();
    const note = await screen.findByTestId("unmodelled-note");
    expect(note).toHaveTextContent(/migrations into the bound enforcement point will be refused/i);
  });

  test("a modelled pair shows no such warning", async () => {
    stubFetch(routes());
    renderDetail();
    await screen.findByRole("heading", { name: "legacy-trino", level: 1 });
    expect(screen.queryByTestId("unmodelled-note")).not.toBeInTheDocument();
  });

  test("delete says egret removes its record and does not touch the cluster, and calls the delete route", async () => {
    const calls = stubFetch(
      routes({ "DELETE /api/control-plane/engines/x1": { status: 204 } }),
    );
    const user = userEvent.setup();
    renderDetail();

    await user.click(await screen.findByRole("button", { name: "More engine actions" }));
    await user.click(await screen.findByRole("menuitem", { name: /Delete engine/ }));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("egret removes its record; your cluster is not touched.");
    await user.type(within(dialog).getByRole("textbox"), "legacy-trino");
    await user.click(within(dialog).getByRole("button", { name: /delete/i }));
    await waitFor(() => expect(calls.some((c) => c.method === "DELETE" && c.path === "/api/control-plane/engines/x1")).toBe(true));
    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent("/control-plane/engines"));
  });

  test("Catalogs tab lists the declared catalogs and attaches and detaches through the registry routes", async () => {
    const calls = stubFetch(
      routes({
        "POST /api/control-plane/catalogs/c2/engines/x1": {
          status: 201,
          body: { engineId: "x1", engineName: "legacy-trino", engineType: "trino", applyStatus: "declared", isPrimary: false, createdAt: "2026-01-03T00:00:00Z" },
        },
        "DELETE /api/control-plane/catalogs/c1/engines/x1": { status: 204 },
      }),
    );
    const user = userEvent.setup();
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=catalogs");

    const row = (await screen.findByText("lake")).closest("tr")!;
    expect(within(row).getByText("declared")).toBeInTheDocument();
    expect(screen.getByText(/does not create these catalogs on your engine/)).toBeInTheDocument();

    await user.click(screen.getByRole("combobox", { name: "Catalog to declare" }));
    await user.click(await screen.findByRole("option", { name: "sales" }));
    await user.click(screen.getByRole("button", { name: "Declare attached" }));
    await waitFor(() => expect(calls.some((c) => c.method === "POST" && c.path.endsWith("/catalogs/c2/engines/x1"))).toBe(true));

    await user.click(within(row).getByRole("button", { name: "Detach" }));
    const confirm = await screen.findByRole("alertdialog");
    await user.click(within(confirm).getByRole("button", { name: "Detach" }));
    await waitFor(() => expect(calls.some((c) => c.method === "DELETE" && c.path.endsWith("/catalogs/c1/engines/x1"))).toBe(true));
  });

  test("Plugin config tab renders every file, warning and assumption, and never a secret", async () => {
    stubFetch(routes());
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=plugin-config");

    expect(await screen.findByText("access-control.properties")).toBeInTheDocument();
    expect(screen.getByText("ranger-trino-security.xml")).toBeInTheDocument();
    expect(screen.getByText(/access-control.name=ranger/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Download access-control.properties" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Copy ranger-trino-security.xml" })).toBeInTheDocument();
    expect(screen.getByText("trino-main")).toBeInTheDocument();
    expect(screen.getByText(PLUGIN_CONFIG.downloadUrl)).toBeInTheDocument();
    const warning = screen.getByText(/set \[catalog\] public_url/);
    expect(warning.closest('[role="note"]')).toHaveTextContent(/^Warning:/);
    expect(screen.getByText("The plugin polls every 30 seconds.")).toBeInTheDocument();
    expect(
      screen.getByText("The engine's Ranger credential (shown once, at registration or rotation)."),
    ).toBeInTheDocument();
    expect(screen.getByText(/needs this engine's Ranger credential/i)).toBeInTheDocument();
    expect(document.body.textContent).not.toContain("tok-must-never-render");
  });

  test("Plugin config on an OPA enforcement point asks the OPA route, not the Ranger one, and shows the files, warnings and what to supply", async () => {
    const calls = stubFetch(
      routes({
        "GET /api/control-plane/policies/services": {
          body: BOUND_PROFILES.map((p) => (p.id === 11 ? { ...p, mechanism: "opa" } : p)),
        },
        "GET /api/control-plane/engines/x1/opa-plugin-config": {
          body: {
            files: [
              { name: "access-control.properties", content: "access-control.name=opa\n" },
              { name: "egret-opa-context.properties", content: "egret.engine=x1\negret.secret=REPLACE\n" },
            ],
            warnings: ["Do not remove opa.policy.batched-uri from access-control.properties: without it Trino sends one request per object."],
            adminMustSupply: ["egret.secret: the engine's Ranger plugin credential"],
            // Not part of the contract: a page that rendered unknown fields would leak it.
            secret: "real-secret-must-never-render",
          },
        },
      }),
    );
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=plugin-config");

    expect(await screen.findByText("egret-opa-context.properties")).toBeInTheDocument();
    expect(screen.getByText("access-control.properties")).toBeInTheDocument();
    expect(screen.getByText(/Do not remove opa\.policy\.batched-uri/)).toBeInTheDocument();
    expect(screen.getByText("egret.secret: the engine's Ranger plugin credential")).toBeInTheDocument();
    expect(calls.some((c) => c.method === "GET" && c.path.endsWith("/engines/x1/opa-plugin-config"))).toBe(true);
    expect(calls.some((c) => c.path.endsWith("/engines/x1/ranger-plugin-config"))).toBe(false);
    expect(document.body.textContent).not.toContain("real-secret-must-never-render");
  });

  test("an OPA route 409 says the enforcement point is no longer on OPA and Reload re-reads the enforcement points", async () => {
    const calls = stubFetch(
      routes({
        "GET /api/control-plane/policies/services": {
          body: BOUND_PROFILES.map((p) => (p.id === 11 ? { ...p, mechanism: "opa" } : p)),
        },
        "GET /api/control-plane/engines/x1/opa-plugin-config": {
          status: 409,
          body: { error: "conflict: enforcement point is not on OPA" },
        },
      }),
    );
    const user = userEvent.setup();
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=plugin-config");
    const note = await screen.findByTestId("plugin-config-not-opa");
    expect(note).toHaveTextContent(/no longer on OPA/);
    expect(note).toHaveTextContent(/Reload/);
    expect(document.body.textContent).not.toContain("No enforcement point is bound");
    expect(document.body.textContent).not.toContain("conflict:");
    const before = calls.filter((c) => c.path.endsWith("/policies/services")).length;
    await user.click(screen.getByRole("button", { name: "Reload" }));
    await waitFor(() =>
      expect(calls.filter((c) => c.path.endsWith("/policies/services")).length).toBeGreaterThan(before),
    );
  });

  test("a Ranger route 409 says the server and the page disagree, not that nothing was ever bound", async () => {
    stubFetch(
      routes({
        "GET /api/control-plane/engines/x1/ranger-plugin-config": {
          status: 409,
          body: { error: "conflict: engine legacy-trino is bound to no enforcement point" },
        },
      }),
    );
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=plugin-config");
    const note = await screen.findByTestId("plugin-config-no-profile");
    expect(note).toHaveTextContent(/differs from this page's enforcement point list/);
    expect(note).toHaveTextContent(/Reload to check, or bind an enforcement point in Settings/);
    expect(document.body.textContent).not.toContain("conflict:");
  });

  // KI-432: GET /policies/services is policy:read — a 403 is Forbidden, no Retry.
  test("Plugin config shows Forbidden (no Retry) when policy:read is refused (KI-432)", async () => {
    const calls = stubFetch(
      routes({
        "GET /api/control-plane/policies/services": { status: 403, body: { error: "forbidden" } },
      }),
    );
    renderDetail(userWith("engine:read"), "/control-plane/engines/x1?tab=plugin-config");
    expect(await screen.findByText("403 — Forbidden")).toBeInTheDocument();
    expect(screen.getByText(/policy:read/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("plugin-config-profiles-error")).not.toBeInTheDocument();
    expect(calls.some((c) => c.path.endsWith("-plugin-config"))).toBe(false);
  });

  test("Plugin config with the enforcement points unreadable shows the error and requests neither plugin route", async () => {
    const calls = stubFetch(
      routes({
        "GET /api/control-plane/policies/services": { status: 500, body: { error: "the enforcement point store is down" } },
        "GET /api/control-plane/engines/x1/opa-plugin-config": { body: { files: [], warnings: [], adminMustSupply: [] } },
      }),
    );
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=plugin-config");
    const err = await screen.findByTestId("plugin-config-profiles-error");
    expect(err).toHaveTextContent(/Could not read the enforcement points/);
    expect(err).toHaveTextContent(/Try again/);
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(calls.some((c) => c.path.endsWith("-plugin-config"))).toBe(false);
    expect(screen.queryByText("access-control.properties")).not.toBeInTheDocument();
  });

  test("Open Settings from the no-profile note switches to the Settings tab (KI-204)", async () => {
    stubFetch(routes({ "GET /api/control-plane/policies/services": { body: PROFILES } }));
    const user = userEvent.setup();
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=plugin-config");
    await user.click(await screen.findByRole("button", { name: "Open Settings" }));
    expect(screen.getByRole("tab", { name: "Settings" })).toHaveAttribute("aria-selected", "true");
  });

  test("Plugin config with the engine's enforcement point missing from the list says so and requests neither plugin route", async () => {
    const calls = stubFetch(routes({ "GET /api/control-plane/policies/services": { body: PROFILES } }));
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=plugin-config");
    const note = await screen.findByTestId("plugin-config-no-profile");
    expect(note).toHaveTextContent(/No enforcement point is bound to this engine yet, or this account cannot see/);
    expect(screen.getByRole("button", { name: "Open Settings" })).toBeInTheDocument();
    expect(calls.some((c) => c.path.endsWith("-plugin-config"))).toBe(false);
  });

  test("Plugin config shows a 5xx as the shared server sentence, not the raw response body", async () => {
    stubFetch(
      routes({
        "GET /api/control-plane/engines/x1/ranger-plugin-config": { status: 500, body: { error: "the vault is sealed" } },
      }),
    );
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=plugin-config");
    expect(await screen.findByText(SERVER_ERROR_TEXT)).toBeInTheDocument();
    expect(screen.queryByText(/the vault is sealed/)).not.toBeInTheDocument();
  });

  test("Settings: saving sends only what changed", async () => {
    const calls = stubFetch(
      routes({
        "PATCH /api/control-plane/engines/x1/external": { body: { ...EXTERNAL_ENGINE, port: 9090 } },
      }),
    );
    const user = userEvent.setup();
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=settings");

    const save = await screen.findByRole("button", { name: "Save changes" });
    expect(save).toBeDisabled();
    expect(save).toHaveAccessibleDescription(/Nothing has changed/);
    const port = screen.getByLabelText("Port");
    await user.clear(port);
    await user.type(port, "9090");
    expect(save).toBeEnabled();
    await user.click(save);
    await waitFor(() => expect(calls.some((c) => c.method === "PATCH")).toBe(true));
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ port: 9090 });
  });

  test("Settings: unbinding the enforcement point sends authzServiceId null", async () => {
    const calls = stubFetch(
      routes({ "PATCH /api/control-plane/engines/x1/external": { body: EXTERNAL_ENGINE } }),
    );
    const user = userEvent.setup();
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=settings");
    const picker = await screen.findByRole("combobox", { name: "Enforcement point" });
    await waitFor(() => expect(picker).toHaveTextContent("trino-main"));
    await user.click(picker);
    await user.click(await screen.findByRole("option", { name: "No enforcement point" }));
    await user.click(screen.getByRole("button", { name: "Save changes" }));
    await waitFor(() => expect(calls.some((c) => c.method === "PATCH")).toBe(true));
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ authzServiceId: null });
  });

  test("Settings: a rebind refused with rule_overlap shows the sentence and the pair, and keeps the form", async () => {
    stubFetch(
      routes({
        "PATCH /api/control-plane/engines/x1/external": {
          status: 409,
          body: {
            error: "Recompiling enforcement point trino-main would emit an order-ambiguous pair.",
            code: "rule_overlap",
            kind: "row_filter",
            coordinate: "lake.sales.orders",
            rules: [
              { id: 3, name: "perm-filter-3" },
              { id: null, name: "analyst-filter" },
            ],
          },
        },
      }),
    );
    const user = userEvent.setup();
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=settings");
    const host = await screen.findByLabelText("Host");
    await user.clear(host);
    await user.type(host, "trino2.corp.example");
    await user.click(screen.getByRole("button", { name: "Save changes" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Recompiling enforcement point trino-main would emit an order-ambiguous pair.");
    expect(within(alert).getByText("perm-filter-3")).toBeInTheDocument();
    expect(within(alert).getByText("analyst-filter")).toBeInTheDocument();
    expect(alert).toHaveTextContent("lake.sales.orders");
    expect(screen.getByLabelText("Host")).toHaveValue("trino2.corp.example");
  });

  test("Settings: a version that is not modelled warns before saving", async () => {
    stubFetch(routes({ "PATCH /api/control-plane/engines/x1/external": { body: EXTERNAL_ENGINE } }));
    const user = userEvent.setup();
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=settings");
    await user.click(await screen.findByRole("combobox", { name: "Plugin version" }));
    await user.click(await screen.findByRole("option", { name: "Other…" }));
    await user.type(screen.getByLabelText("Other plugin version"), "2.6.0");
    expect(await screen.findByTestId("unmodelled-note")).toHaveTextContent(/will be refused/);
    // A pair egret models (Trino at 2.8.0) carries no warning.
    await user.clear(screen.getByLabelText("Other plugin version"));
    await user.type(screen.getByLabelText("Other plugin version"), "2.8.0");
    expect(screen.queryByTestId("unmodelled-note")).not.toBeInTheDocument();
  });

  test("Settings: when the modelled versions cannot be loaded, it says so and that the server checks the version", async () => {
    stubFetch(
      routes({
        "GET /api/control-plane/engines/modelled-ranger-plugins": { status: 500, body: { error: "boom" } },
      }),
    );
    renderDetail(ADMIN, "/control-plane/engines/x1?tab=settings");
    expect(await screen.findByTestId("modelled-unavailable")).toHaveTextContent(
      /could not be loaded.*server checks the version/,
    );
  });

  test("a read-only user sees the engine and its config but no write control, and is told why", async () => {
    stubFetch(routes());
    const user = userEvent.setup();
    renderDetail(userWith("engine:read", "catalog_registry:read"));

    await screen.findByRole("heading", { name: "legacy-trino", level: 1 });
    expect(screen.queryByRole("button", { name: "More engine actions" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "Settings" }));
    expect(await screen.findByText(/needs the engine:update permission/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Save changes" })).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Host")).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "Catalogs" }));
    expect(await screen.findByText("lake")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Detach" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Declare attached" })).not.toBeInTheDocument();
    expect(screen.getByText(/needs the catalog_registry:update permission/)).toBeInTheDocument();
  });
});
