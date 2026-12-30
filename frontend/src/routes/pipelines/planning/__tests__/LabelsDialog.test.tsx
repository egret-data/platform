import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { DbtPlanningLabel } from "@/api/generated/model";
import { LabelsDialog } from "../LabelsDialog";
import { LABELS } from "./planData";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  calls: [] as { method: string; path: string; body: unknown }[],
  reply: (_method: string, _path: string, _body: unknown): unknown => undefined,
}));

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (perm: string | readonly string[] | undefined) => {
    if (perm === undefined) return true;
    return typeof perm === "string" ? h.perms.has(perm) : perm.some((p) => h.perms.has(p));
  },
  useWorkspaceFeatures: () => ["dbt"],
}));

vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
    const method = (init?.method ?? "GET").toUpperCase();
    const raw = init?.body;
    const body = typeof raw === "string" ? JSON.parse(raw) : undefined;
    h.calls.push({ method, path, body });
    const r = h.reply(method, path, body);
    if (r instanceof Error) throw r;
    return await r;
  }),
}));

const clone = <T,>(value: T): T => JSON.parse(JSON.stringify(value)) as T;

let labels: DbtPlanningLabel[];

function defaults(method: string, path: string, body: unknown): unknown {
  const p = new URL(path, "http://x").pathname;
  if (method === "GET" && p === "/ws/acme/dbt/plan/labels") return { items: clone(labels) };
  const one = /^\/ws\/acme\/dbt\/plan\/labels\/([^/]+)$/.exec(p);
  if (one) {
    const found = labels.find((l) => l.id === one[1]);
    if (!found) return new ApiError(404, "No such label", "not_found");
    if (method === "PATCH") {
      const input = (body ?? {}) as { name?: string | null; color?: DbtPlanningLabel["color"] | null };
      if (input.name !== undefined) found.name = input.name ?? found.name;
      if (input.color !== undefined) found.color = input.color ?? found.color;
      return clone(found);
    }
    if (method === "DELETE") {
      labels = labels.filter((l) => l.id !== found.id);
      return undefined;
    }
  }
  return new ApiError(404, "not found", "not_found");
}

function renderDialog(onOpenChange: (open: boolean) => void = () => undefined) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: 0 }, mutations: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <LabelsDialog ws="acme" onOpenChange={onOpenChange} />
    </QueryClientProvider>,
  );
}

const writes = () => h.calls.filter((c) => c.method !== "GET");

beforeEach(() => {
  h.perms = new Set(["dbt:read", "dbt:plan:read", "dbt:plan:write"]);
  h.calls = [];
  labels = clone(LABELS);
  h.reply = (method, path, body) => defaults(method, path, body);
});

describe("Labels dialog", () => {
  it("offers the eight colours and saves the picked one", async () => {
    const user = userEvent.setup();
    renderDialog();
    const dialog = await screen.findByRole("dialog", { name: "Labels" });
    expect(await within(dialog).findByText("airflow")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Colour of airflow" }));
    const items = await screen.findAllByRole("menuitemradio");
    expect(items).toHaveLength(8);
    expect(items.map((i) => i.textContent)).toEqual(["Gray", "Red", "Orange", "Yellow", "Green", "Teal", "Blue", "Purple"]);
    expect(screen.getByRole("menuitemradio", { name: "Teal" })).toHaveAttribute("aria-checked", "true");
    await user.click(screen.getByRole("menuitemradio", { name: "Blue" }));
    await waitFor(() =>
      expect(writes().some((c) => c.method === "PATCH" && c.path.endsWith("/labels/label-airflow"))).toBe(true),
    );
    expect(writes().find((c) => c.method === "PATCH")!.body).toEqual({ color: "blue" });
    const chip = await within(dialog).findByText("airflow");
    expect(chip.className).toContain("bg-label-blue");
  });

  it("renames a label; names with a comma or a quote are refused with a sentence; a server refusal keeps the text", async () => {
    const user = userEvent.setup();
    renderDialog();
    const dialog = await screen.findByRole("dialog", { name: "Labels" });
    await within(dialog).findByText("airflow");
    await user.click(within(dialog).getByRole("button", { name: "Rename airflow" }));
    const input = within(dialog).getByRole("textbox", { name: "Label name" });
    expect(input).toHaveValue("airflow");
    await user.clear(input);
    await user.type(input, "air,flow");
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "A label name cannot contain a comma or a double quote.",
    );
    expect(writes()).toHaveLength(0);
    expect(input).toHaveValue("air,flow");
    await user.clear(input);
    await user.type(input, 'air"flow');
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "A label name cannot contain a comma or a double quote.",
    );
    expect(writes()).toHaveLength(0);

    await user.clear(input);
    await user.type(input, "data");
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(writes()).toHaveLength(1));
    expect(writes()[0]!.body).toEqual({ name: "data" });
    expect(await within(dialog).findByText("data")).toBeInTheDocument();
    expect(within(dialog).queryByRole("textbox", { name: "Label name" })).not.toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "Rename data" }));
    const again = within(dialog).getByRole("textbox", { name: "Label name" });
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "PATCH" && p === "/ws/acme/dbt/plan/labels/label-airflow") {
        return new ApiError(409, "A label with that name already exists.", "plan_label_exists", {
          error: "A label with that name already exists.",
          code: "plan_label_exists",
        });
      }
      return defaults(method, path, body);
    };
    await user.clear(again);
    await user.type(again, "dbt");
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("A label with that name already exists.");
    expect(again).toHaveValue("dbt");
  });

  it("deletes a label after a confirmation and removes it from issues", async () => {
    const user = userEvent.setup();
    renderDialog();
    const dialog = await screen.findByRole("dialog", { name: "Labels" });
    await within(dialog).findByText("airflow");
    await user.click(within(dialog).getByRole("button", { name: "Delete airflow" }));
    const confirm = await screen.findByRole("alertdialog");
    expect(confirm).toHaveTextContent("Delete airflow?");
    expect(confirm).toHaveTextContent("This label will be removed from every issue.");
    await user.click(within(confirm).getByRole("button", { name: "Cancel" }));
    expect(writes()).toHaveLength(0);
    await user.click(within(dialog).getByRole("button", { name: "Delete airflow" }));
    const confirmAgain = await screen.findByRole("alertdialog");
    await user.click(within(confirmAgain).getByRole("button", { name: "Delete" }));
    await waitFor(() =>
      expect(writes().some((c) => c.method === "DELETE" && c.path.endsWith("/labels/label-airflow"))).toBe(true),
    );
    await waitFor(() => expect(within(dialog).queryByText("airflow")).not.toBeInTheDocument());
  });

  it("a refused delete shows the error, stays open and disables Delete while pending, and closes on success", async () => {
    const user = userEvent.setup();
    renderDialog();
    const dialog = await screen.findByRole("dialog", { name: "Labels" });
    await within(dialog).findByText("airflow");
    await user.click(within(dialog).getByRole("button", { name: "Delete airflow" }));
    const confirm = await screen.findByRole("alertdialog");
    let fail: (error: unknown) => void = () => undefined;
    h.reply = (method, path, body) => {
      const p = new URL(path, "http://x").pathname;
      if (method === "DELETE" && p === "/ws/acme/dbt/plan/labels/label-airflow") {
        return new Promise((_resolve, reject) => {
          fail = reject;
        });
      }
      return defaults(method, path, body);
    };
    const action = within(confirm).getByRole("button", { name: "Delete" });
    await user.click(action);
    expect(action).toBeDisabled();
    fail(new ApiError(409, "This label is used by a saved filter.", "plan_label_in_use", { error: "This label is used by a saved filter.", code: "plan_label_in_use" }));
    expect(await within(confirm).findByRole("alert")).toHaveTextContent("This label is used by a saved filter.");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(within(confirm).getByRole("button", { name: "Delete" })).not.toBeDisabled();
    h.reply = (method, path, body) => defaults(method, path, body);
    await user.click(within(confirm).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await waitFor(() => expect(within(dialog).queryByText("airflow")).not.toBeInTheDocument());
  });

  it("Escape while renaming a label ends only the rename", async () => {
    const user = userEvent.setup();
    const onOpenChange = vi.fn();
    renderDialog(onOpenChange);
    const dialog = await screen.findByRole("dialog", { name: "Labels" });
    await within(dialog).findByText("airflow");
    await user.click(within(dialog).getByRole("button", { name: "Rename airflow" }));
    expect(within(dialog).getByRole("textbox", { name: "Label name" })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(onOpenChange).not.toHaveBeenCalledWith(false);
    expect(screen.getByRole("dialog", { name: "Labels" })).toBeInTheDocument();
    expect(within(dialog).queryByRole("textbox", { name: "Label name" })).not.toBeInTheDocument();
  });
});
