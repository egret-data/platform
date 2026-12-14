import { describe, it, expect, vi, beforeEach } from "vitest";
import { useState } from "react";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";

const secretsMock = vi.fn();

vi.mock("@/api/secrets", () => ({
  useSecrets: () => secretsMock(),
}));

import { SecretPicker, type SecretSelection } from "@/components/SecretPicker";

// Drive the underlying Radix Select via its hidden native <select>.
function selectOption(value: string) {
  const native = Array.from(
    document.querySelectorAll<HTMLSelectElement>("select"),
  ).find((s) => Array.from(s.options).some((o) => o.value === value));
  if (!native) throw new Error(`option ${value} not found`);
  fireEvent.change(native, { target: { value } });
}

// Controlled wrapper so the picker's emitted selection feeds back as its value,
// matching how the connection forms drive it.
// Radix Select only renders its hidden native <select> (which the tests drive)
// when it lives inside a <form>, matching how the connection dialogs mount it.
function Harness({
  hasExisting,
  initialValue,
  onEmit,
  onInvalidChange,
}: {
  hasExisting?: boolean;
  initialValue?: SecretSelection;
  onEmit: (v: SecretSelection) => void;
  onInvalidChange?: (invalid: boolean) => void;
}) {
  const [val, setVal] = useState<SecretSelection>(initialValue ?? {});
  return (
    <form>
      <SecretPicker
        ws="eng"
        value={val}
        hasExisting={hasExisting}
        onChange={(v) => {
          setVal(v);
          onEmit(v);
        }}
        onInvalidChange={onInvalidChange}
      />
    </form>
  );
}

beforeEach(() => {
  secretsMock.mockReset();
  secretsMock.mockReturnValue({
    data: [
      { id: "sec-1", name: "prod-secret", used_by: 1, created_at: "2025-01-01T00:00:00Z" },
      { id: "sec-2", name: "staging-secret", used_by: 0, created_at: "2025-01-01T00:00:00Z" },
    ],
    isLoading: false,
    isError: false,
    error: null,
  });
});

describe("SecretPicker", () => {
  it("lists the named secrets and a '＋ New secret' item", () => {
    render(<Harness onEmit={vi.fn()} />);
    const opts = Array.from(document.querySelectorAll("option")).map((o) => o.value);
    expect(opts).toContain("sec-1");
    expect(opts).toContain("sec-2");
    expect(opts).toContain("__new__");
  });

  it("emits { secret_id } when an existing secret is picked", () => {
    const onEmit = vi.fn();
    render(<Harness onEmit={onEmit} />);

    selectOption("sec-2");

    expect(onEmit).toHaveBeenCalledWith({ secret_id: "sec-2" });
  });

  it("reveals name + value inputs and emits { new_secret } when creating", async () => {
    const onEmit = vi.fn();
    render(<Harness onEmit={onEmit} />);

    selectOption("__new__");

    await waitFor(() => screen.getByLabelText(/new secret name/i));

    fireEvent.change(screen.getByLabelText(/new secret name/i), {
      target: { value: "fresh-secret" },
    });
    fireEvent.change(screen.getByLabelText(/new secret value/i), {
      target: { value: "p@ss" },
    });

    expect(onEmit).toHaveBeenLastCalledWith({
      new_secret: { name: "fresh-secret", value: "p@ss" },
    });
  });

  it("offers a 'Keep current secret' item when hasExisting and emits {} for it", () => {
    const onEmit = vi.fn();
    render(<Harness hasExisting onEmit={onEmit} />);

    const opts = Array.from(document.querySelectorAll("option")).map((o) => o.value);
    expect(opts).toContain("__keep__");

    // Pick an existing secret first, then switch back to "Keep current".
    selectOption("sec-1");
    selectOption("__keep__");
    expect(onEmit).toHaveBeenLastCalledWith({});
  });
});

describe("SecretPicker and system secrets (KI-207)", () => {
  it("does not offer a secret egret manages itself", () => {
    secretsMock.mockReturnValue({
      data: [
        { id: "sec-1", name: "prod-secret", used_by: 1, system_managed: false },
        { id: "sys-1", name: "engine-internal-x", used_by: 0, system_managed: true },
      ],
      isLoading: false,
      isError: false,
      error: null,
    });
    render(<Harness onEmit={() => {}} />);
    const values = Array.from(document.querySelectorAll("option")).map((o) => o.value);
    expect(values).toContain("sec-1");
    expect(values).not.toContain("sys-1");
  });
});

describe("SecretPicker loading and error states", () => {
  it("shows a skeleton while secrets load with the labelled trigger kept mounted and disabled", () => {
    secretsMock.mockReturnValue({ data: undefined, isLoading: true, isError: false, error: null });
    const onEmit = vi.fn();
    const onInvalid = vi.fn();
    render(<Harness onEmit={onEmit} onInvalidChange={onInvalid} />);
    expect(screen.getByTestId("list-skeleton")).toBeTruthy();
    const trigger = screen.getByLabelText("Secret");
    expect(trigger).toBeDisabled();
    expect(onEmit).not.toHaveBeenCalled();
    expect(onInvalid).not.toHaveBeenCalledWith(true);
  });

  it("shows the load error inline with Retry and still offers a new secret", async () => {
    const refetch = vi.fn();
    secretsMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: new Error("secrets unavailable"),
      refetch,
    });
    const onEmit = vi.fn();
    const onInvalid = vi.fn();
    render(<Harness onEmit={onEmit} onInvalidChange={onInvalid} />);
    expect(screen.getByRole("alert")).toHaveTextContent("secrets unavailable");
    const values = Array.from(document.querySelectorAll("option")).map((o) => o.value);
    expect(values).not.toContain("sec-1");
    expect(values).toContain("__new__");
    expect(onEmit).not.toHaveBeenCalled();
    expect(onInvalid).not.toHaveBeenCalledWith(true);

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(refetch).toHaveBeenCalledTimes(1);

    selectOption("__new__");
    await waitFor(() => screen.getByLabelText(/new secret name/i));
  });

  it("keeps 'Keep current secret' available and emits {} when loading fails with an existing secret", () => {
    secretsMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: new Error("secrets unavailable"),
      refetch: vi.fn(),
    });
    const onEmit = vi.fn();
    render(
      <Harness
        hasExisting
        initialValue={{ secret_id: "sec-missing" }}
        onEmit={onEmit}
      />,
    );
    expect(screen.getByRole("combobox")).toHaveTextContent("Selected secret");
    expect(screen.getByRole("alert")).toBeInTheDocument();
    const options = Array.from(document.querySelectorAll("option"));
    expect(options.map((o) => o.textContent)).toContain("Keep current secret");
    expect(onEmit).not.toHaveBeenCalled();

    selectOption("__keep__");
    expect(onEmit).toHaveBeenLastCalledWith({});
  });
});

describe("SecretPicker stale and fallback selection", () => {
  it("shows the selected-secret fallback with its id while secrets load", () => {
    secretsMock.mockReturnValue({ data: undefined, isLoading: true, isError: false, error: null });
    const onEmit = vi.fn();
    render(<Harness initialValue={{ secret_id: "sec-9" }} onEmit={onEmit} />);
    const trigger = screen.getByRole("combobox");
    expect(trigger).toHaveTextContent("Selected secret: sec-9");
    expect(trigger).toBeDisabled();
    const values = Array.from(document.querySelectorAll("option")).map((o) => o.value);
    expect(values).toContain("sec-9");
    expect(onEmit).not.toHaveBeenCalled();
  });

  it("shows the selected-secret fallback with its id when the list fails to load", () => {
    secretsMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: new Error("secrets unavailable"),
      refetch: vi.fn(),
    });
    const onEmit = vi.fn();
    render(<Harness initialValue={{ secret_id: "sec-9" }} onEmit={onEmit} />);
    const trigger = screen.getByRole("combobox");
    expect(trigger).toHaveTextContent("Selected secret: sec-9");
    const values = Array.from(document.querySelectorAll("option")).map((o) => o.value);
    expect(values).toContain("sec-9");
    expect(screen.queryByText(/no longer exists/i)).not.toBeInTheDocument();
    expect(onEmit).not.toHaveBeenCalled();
  });

  it("shows a loaded secret that is in the list as a normal selection", () => {
    const onEmit = vi.fn();
    render(<Harness initialValue={{ secret_id: "sec-2" }} onEmit={onEmit} />);
    const trigger = screen.getByRole("combobox");
    expect(trigger).toHaveTextContent("staging-secret");
    expect(trigger).not.toHaveTextContent(/Selected secret/i);
    expect(trigger).not.toHaveAttribute("aria-invalid", "true");
    expect(screen.queryByText(/no longer exists/i)).not.toBeInTheDocument();
    expect(onEmit).not.toHaveBeenCalled();
  });

  it("does not treat a missing secret as selected after load, shows a message, and clears it", async () => {
    const onEmit = vi.fn();
    const onInvalid = vi.fn();
    render(
      <Harness initialValue={{ secret_id: "sec-gone" }} onEmit={onEmit} onInvalidChange={onInvalid} />,
    );
    const trigger = screen.getByRole("combobox");
    expect(trigger).not.toHaveTextContent(/Selected secret/i);
    expect(trigger).toHaveTextContent("Select a secret");
    expect(trigger).toHaveAttribute("aria-invalid", "true");
    expect(trigger).toHaveAttribute("aria-describedby", "secret-picker-error");
    expect(screen.getByText("This secret no longer exists — pick another")).toBeInTheDocument();
    const options = Array.from(document.querySelectorAll("option"));
    expect(options.map((o) => o.value)).not.toContain("sec-gone");
    expect(options.map((o) => o.textContent)).not.toContain("Selected secret");
    await waitFor(() => expect(onInvalid).toHaveBeenLastCalledWith(true));
    await waitFor(() => expect(onEmit).toHaveBeenCalledWith({}));
    // The field stays in its error state after the stale id is cleared.
    expect(screen.getByText(/no longer exists/i)).toBeInTheDocument();

    selectOption("sec-1");
    await waitFor(() => expect(screen.queryByText(/no longer exists/i)).not.toBeInTheDocument());
    await waitFor(() => expect(onInvalid).toHaveBeenLastCalledWith(false));
    expect(onEmit).toHaveBeenLastCalledWith({ secret_id: "sec-1" });
  });

  it("treats a selected system-managed secret as gone after load", async () => {
    secretsMock.mockReturnValue({
      data: [
        { id: "sec-1", name: "prod-secret", used_by: 1, system_managed: false },
        { id: "sys-1", name: "engine-internal-x", used_by: 0, system_managed: true },
      ],
      isLoading: false,
      isError: false,
      error: null,
    });
    const onEmit = vi.fn();
    render(<Harness initialValue={{ secret_id: "sys-1" }} onEmit={onEmit} />);
    expect(screen.getByRole("combobox")).not.toHaveTextContent(/Selected secret/i);
    expect(screen.getByText(/no longer exists/i)).toBeInTheDocument();
    await waitFor(() => expect(onEmit).toHaveBeenCalledWith({}));
  });

  it("keeps the selected id when the query has no data yet but is not loading or errored", () => {
    secretsMock.mockReturnValue({ data: undefined, isLoading: false, isError: false, error: null });
    const onEmit = vi.fn();
    const onInvalid = vi.fn();
    render(
      <Harness initialValue={{ secret_id: "sec-9" }} onEmit={onEmit} onInvalidChange={onInvalid} />,
    );
    expect(screen.queryByText(/no longer exists/i)).not.toBeInTheDocument();
    expect(screen.getByLabelText("Secret")).not.toHaveAttribute("aria-invalid", "true");
    expect(onEmit).not.toHaveBeenCalled();
    expect(onInvalid).not.toHaveBeenCalledWith(true);
  });

  it("reports a stale secret in edit mode and clears the error when another is picked", async () => {
    const onEmit = vi.fn();
    const onInvalid = vi.fn();
    render(
      <Harness
        hasExisting
        initialValue={{ secret_id: "sec-gone" }}
        onEmit={onEmit}
        onInvalidChange={onInvalid}
      />,
    );
    const trigger = screen.getByRole("combobox");
    expect(trigger).toHaveTextContent("Select a secret");
    expect(trigger).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByText(/no longer exists/i)).toBeInTheDocument();
    expect(Array.from(document.querySelectorAll("option")).map((o) => o.value)).toContain("__keep__");
    await waitFor(() => expect(onInvalid).toHaveBeenLastCalledWith(true));
    await waitFor(() => expect(onEmit).toHaveBeenCalledWith({}));

    selectOption("sec-1");
    await waitFor(() => expect(onInvalid).toHaveBeenLastCalledWith(false));
    expect(onEmit).toHaveBeenLastCalledWith({ secret_id: "sec-1" });
    expect(screen.queryByText(/no longer exists/i)).not.toBeInTheDocument();
  });
});
