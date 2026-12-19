import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, test, vi } from "vitest";

vi.mock("@/api/controlPlane");

import * as api from "@/api/controlPlane";
import { ApiError } from "@/api/client";
import { SecretSelect, StorageSelect } from "@/routes/control-plane/catalogs/kinds/pickers";

/**
 * N-3. A picker whose list failed to load used to render the same row as one
 * whose list loaded and was empty: "No storage connections" / "No secrets".
 * The two are different facts — one is a platform with nothing configured, the
 * other is a read egret could not complete — and only the second has a remedy,
 * so only the second offers Retry.
 */

const STORAGE = { id: "st-1", name: "lake" };
const SECRET = { id: "sec-1", name: "db-pass", system_managed: false };
/** The pickers read only `id`/`name`, but the mocked fetchers are typed. */
const STORAGE_LIST = [STORAGE] as unknown as Awaited<ReturnType<typeof api.listStorage>>;
const SECRET_LIST = [SECRET] as unknown as Awaited<ReturnType<typeof api.listSecrets>>;

function renderPicker(ui: React.ReactElement) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={qc}>{ui}</QueryClientProvider>);
}

const setup = () => userEvent.setup({ pointerEventsCheck: 0 });

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.listStorage).mockResolvedValue(STORAGE_LIST);
  vi.mocked(api.listSecrets).mockResolvedValue(SECRET_LIST);
});

describe("StorageSelect", () => {
  test("a failed list is an error with a Retry, not the empty state", async () => {
    vi.mocked(api.listStorage).mockRejectedValue(new ApiError(500, "boom"));
    const user = setup();
    renderPicker(<StorageSelect id="st" value="" onChange={() => {}} />);

    expect(await screen.findByText(/couldn't load storage connections/i)).toBeInTheDocument();
    // Read the Retry line before opening the list: a Radix Select marks the
    // rest of the document `aria-hidden` while its listbox is open, so a role
    // query cannot see the button afterwards.
    expect(screen.getByRole("button", { name: /retry/i })).toBeInTheDocument();
    await user.click(screen.getByRole("combobox"));
    expect(
      await screen.findByRole("option", { name: /couldn't load storage connections/i }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: /no storage connections/i })).toBeNull();
  });

  test("Retry reads the list again and the options appear", async () => {
    vi.mocked(api.listStorage)
      .mockRejectedValueOnce(new ApiError(500, "boom"))
      .mockResolvedValue(STORAGE_LIST);
    const user = setup();
    renderPicker(<StorageSelect id="st" value="" onChange={() => {}} />);

    await user.click(await screen.findByRole("button", { name: /retry/i }));
    await waitFor(() => expect(api.listStorage).toHaveBeenCalledTimes(2));

    await user.click(screen.getByRole("combobox"));
    expect(await screen.findByRole("option", { name: "lake" })).toBeInTheDocument();
    expect(screen.queryByText(/couldn't load/i)).toBeNull();
  });

  test("a list that loads and is empty says there are none", async () => {
    vi.mocked(api.listStorage).mockResolvedValue([]);
    const user = setup();
    renderPicker(<StorageSelect id="st" value="" onChange={() => {}} />);

    await user.click(screen.getByRole("combobox"));
    expect(
      await screen.findByRole("option", { name: /no storage connections/i }),
    ).toBeInTheDocument();
    expect(screen.queryByText(/couldn't load/i)).toBeNull();
  });
});

describe("SecretSelect", () => {
  test("a failed list is an error with a Retry, not the empty state", async () => {
    vi.mocked(api.listSecrets).mockRejectedValue(new ApiError(500, "boom"));
    const user = setup();
    renderPicker(<SecretSelect id="sec" value="" onChange={() => {}} />);

    expect(await screen.findByText(/couldn't load secrets/i)).toBeInTheDocument();
    // Before opening the list: Radix hides the rest of the document while its
    // listbox is open, so a role query cannot see this button afterwards.
    expect(screen.getByRole("button", { name: /retry/i })).toBeInTheDocument();
    await user.click(screen.getByRole("combobox"));
    expect(
      await screen.findByRole("option", { name: /couldn't load secrets/i }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: /no secrets/i })).toBeNull();
  });

  test("an empty list says there are none", async () => {
    vi.mocked(api.listSecrets).mockResolvedValue([]);
    const user = setup();
    renderPicker(<SecretSelect id="sec" value="" onChange={() => {}} />);

    await user.click(screen.getByRole("combobox"));
    expect(await screen.findByRole("option", { name: /no secrets/i })).toBeInTheDocument();
    expect(screen.queryByText(/couldn't load/i)).toBeNull();
  });
});
