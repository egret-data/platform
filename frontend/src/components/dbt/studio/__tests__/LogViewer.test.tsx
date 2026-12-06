import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import type { DbtLogLineDto } from "@/api/generated/model";

const hook = vi.hoisted(() => ({ useInvocationLogs: vi.fn() }));
vi.mock("../useInvocationLogs", () => hook);

import { LogViewer } from "../LogViewer";

afterEach(() => {
  cleanup();
  hook.useInvocationLogs.mockReset();
});

const line = (seq: number, message: string, level = "info"): DbtLogLineDto => ({ seq, ts: `2026-01-01T10:00:0${seq}Z`, level, message });
const logs = (lines: DbtLogLineDto[], error: string | null = null) => hook.useInvocationLogs.mockReturnValue({ lines, error });

describe("LogViewer", () => {
  it("follows the invocation it is given, with the running flag", () => {
    logs([]);
    render(<LogViewer ws="acme" projectId="p1" invocationId="inv1" running />);
    expect(hook.useInvocationLogs).toHaveBeenCalledWith("acme", "p1", "inv1", true);
  });

  it("shows each line with its time", () => {
    logs([line(1, "Concurrency: 4 threads"), line(2, "1 of 2 OK")]);
    render(<LogViewer ws="w" projectId="p" invocationId="i" running={false} />);
    const log = screen.getByRole("log", { name: "Command log" });
    expect(log.textContent).toContain("10:00:01 Concurrency: 4 threads");
    expect(log.textContent).toContain("10:00:02 1 of 2 OK");
  });

  it("narrows to lines containing the filter, and says when none match", () => {
    logs([line(1, "Found 3 models"), line(2, "Finished running")]);
    const { rerender } = render(<LogViewer ws="w" projectId="p" invocationId="i" running={false} filter="FINISHED" />);
    const log = screen.getByRole("log");
    expect(log.textContent).toContain("Finished running");
    expect(log.textContent).not.toContain("Found 3 models");
    rerender(<LogViewer ws="w" projectId="p" invocationId="i" running={false} filter="zzz" />);
    expect(screen.getByText("No log line matches the filter.")).toBeTruthy();
  });

  it("says Waiting while running with no output, and No output when finished empty", () => {
    logs([]);
    const { rerender } = render(<LogViewer ws="w" projectId="p" invocationId="i" running />);
    expect(screen.getByText("Waiting for output…")).toBeTruthy();
    rerender(<LogViewer ws="w" projectId="p" invocationId="i" running={false} />);
    expect(screen.getByText("No output.")).toBeTruthy();
  });

  it("marks error lines and shows the stream error under the log", () => {
    logs([line(1, "Database Error", "error")], "connection lost");
    render(<LogViewer ws="w" projectId="p" invocationId="i" running={false} />);
    expect(screen.getByText("Database Error").closest("div")?.className).toContain("text-destructive");
    expect(screen.getByText("Log stream: connection lost")).toBeTruthy();
  });

  it("sets the backend's truncation line apart: italic with an icon, only for a warn line with that prefix", () => {
    const msg = "log truncated: a step keeps at most 10000 lines and 10485760 bytes";
    logs([line(1, "ordinary"), line(2, msg, "warn"), line(3, "log truncated: but info level", "info"), line(4, "warn without the prefix", "warn")]);
    render(<LogViewer ws="w" projectId="p" invocationId="i" running={false} />);
    const marked = screen.getByRole("log").querySelectorAll("[data-truncated]");
    expect(marked).toHaveLength(1);
    expect(marked[0].textContent).toBe(msg);
    expect(marked[0].className).toContain("italic");
    expect(marked[0].querySelector("svg")).not.toBeNull();
    expect(screen.getByText("warn without the prefix").closest("div")?.className).not.toContain("italic");
  });

  it("keeps the tail in view only while the reader has not scrolled up", async () => {
    logs([line(1, "a")]);
    const { rerender } = render(<LogViewer ws="w" projectId="p" invocationId="i" running />);
    const el = screen.getByRole("log");
    let top = 0;
    Object.defineProperty(el, "scrollHeight", { configurable: true, value: 1000 });
    Object.defineProperty(el, "clientHeight", { configurable: true, value: 100 });
    Object.defineProperty(el, "scrollTop", { configurable: true, get: () => top, set: (v: number) => { top = v; } });
    logs([line(1, "a"), line(2, "b")]);
    rerender(<LogViewer ws="w" projectId="p" invocationId="i" running />);
    expect(top).toBe(1000);
    top = 100; // the reader scrolled up, far from the bottom
    el.dispatchEvent(new Event("scroll", { bubbles: true }));
    logs([line(1, "a"), line(2, "b"), line(3, "c")]);
    rerender(<LogViewer ws="w" projectId="p" invocationId="i" running />);
    expect(top).toBe(100);
  });
});
