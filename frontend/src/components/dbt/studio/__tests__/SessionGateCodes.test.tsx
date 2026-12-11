import { render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { SessionGate } from "../SessionGate";

const failed = (error: string | null) =>
  ({ kind: "session", session: { state: "failed", error } }) as unknown as Parameters<typeof SessionGate>[0]["phase"];

function gate(props: Partial<Parameters<typeof SessionGate>[0]>) {
  return render(
    <MemoryRouter>
      <SessionGate phase={failed(null)} onStart={vi.fn()} starting={false} startError={null} {...props}>
        {() => null}
      </SessionGate>
    </MemoryRouter>,
  );
}

describe("SessionGate error codes", () => {
  it("offers Reopen session and the CA sentence on session_tls_failed", () => {
    gate({ startError: new ApiError(503, "tls", "session_tls_failed") });
    expect(screen.getByText(/secure connection between Egret and the dbt session/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reopen session" })).toBeEnabled();
  });
  it("reads the code from a failed session's error text too", () => {
    gate({ phase: failed("session_tls_failed: handshake") });
    expect(screen.getByRole("button", { name: "Reopen session" })).toBeInTheDocument();
    expect(screen.queryByTestId("dbt-session-failed-detail")).toBeNull();
    expect(screen.queryByText(/handshake/)).toBeNull();
  });
  it("shows no retry button when dbt is not configured", () => {
    gate({ startError: new ApiError(503, "x", "dbt_not_configured") });
    expect(screen.getByText(/not switched on for this server/)).toBeInTheDocument();
    expect(screen.queryByRole("button")).toBeNull();
  });
  it("keeps Try again for any other failure", () => {
    gate({});
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
  });
  describe("a refused start while the phase is still loading or none", () => {
    for (const kind of ["none", "loading"] as const) {
      it(`stops the spinner and says why (${kind})`, () => {
        gate({ phase: { kind } as never, startError: new ApiError(503, "x", "dbt_not_configured") });
        expect(screen.queryByTestId("dbt-session-wait")).toBeNull();
        expect(screen.getByText(/not switched on for this server/)).toBeInTheDocument();
        expect(screen.queryByRole("button")).toBeNull();
      });
    }
    it("offers Try again when another start error can be retried", () => {
      const onStart = vi.fn();
      gate({ phase: { kind: "none" } as never, startError: new ApiError(500, "boom"), onStart });
      expect(screen.queryByTestId("dbt-session-wait")).toBeNull();
      screen.getByRole("button", { name: "Try again" }).click();
      expect(onStart).toHaveBeenCalled();
    });
    it("offers Reopen session on session_tls_failed", () => {
      gate({ phase: { kind: "loading" } as never, startError: new ApiError(503, "tls", "session_tls_failed") });
      expect(screen.getByRole("button", { name: "Reopen session" })).toBeEnabled();
    });
    it("keeps the spinner while no start has failed", () => {
      gate({ phase: { kind: "none" } as never });
      expect(screen.getByTestId("dbt-session-wait")).toBeInTheDocument();
    });
  });
});
