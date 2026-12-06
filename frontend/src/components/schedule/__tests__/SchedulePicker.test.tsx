import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { DEFAULT_SCHEDULE, fromCron, type StructuredSchedule } from "@/lib/cronSchedule";
import { SchedulePicker, SchedulePreview, TimezoneSelect, scheduleRowProps } from "../SchedulePicker";

afterEach(cleanup);

const base = (over: Partial<Parameters<typeof SchedulePicker>[0]> = {}) => ({
  sched: DEFAULT_SCHEDULE,
  onSched: vi.fn(),
  crontab: "0 9 * * *",
  onCrontab: vi.fn(),
  rawCron: false,
  onRawCron: vi.fn(),
  timezone: "UTC",
  ...over,
});

describe("SchedulePicker", () => {
  it("shows the structured controls for the period, with ids under the prefix", () => {
    const sched: StructuredSchedule = { ...DEFAULT_SCHEDULE, period: "weekly", weekday: 2, hour: 9, minute: 0 };
    const { container } = render(<SchedulePicker {...base({ sched, idPrefix: "job" })} />);
    expect(container.querySelector("#job-period")).not.toBeNull();
    expect(container.querySelector("#job-weekday")).not.toBeNull();
    expect(container.querySelector("#job-time")).not.toBeNull();
    expect(container.querySelector("#sched-period")).toBeNull();
    expect(screen.getByText("On")).toBeTruthy();
    expect(screen.getByText("At")).toBeTruthy();
  });

  it("offers an interval, not a time of day, for every-N-minutes", () => {
    const sched: StructuredSchedule = { ...DEFAULT_SCHEDULE, period: "minutes", every: 15 };
    render(<SchedulePicker {...base({ sched })} />);
    expect(screen.getByText("Every")).toBeTruthy();
    expect(screen.queryByText("At")).toBeNull();
  });

  it("raw mode edits the expression and describes it in words", async () => {
    const onCrontab = vi.fn();
    render(<SchedulePicker {...base({ rawCron: true, onCrontab })} />);
    const input = screen.getByRole("textbox") as HTMLInputElement;
    expect(input.id).toBe("sched-cron");
    expect(screen.getByText(/Runs/).textContent).toMatch(/0 9 \* \* \*/);
    await userEvent.type(input, "x");
    expect(onCrontab).toHaveBeenCalledWith("0 9 * * *x");
  });

  it("switches back to the picker with the parsed expression", () => {
    const onSched = vi.fn();
    const onRawCron = vi.fn();
    render(<SchedulePicker {...base({ rawCron: true, crontab: "30 6 * * *", onSched, onRawCron })} />);
    fireEvent.click(screen.getByRole("button", { name: "Use the simple picker" }));
    expect(onSched).toHaveBeenCalledWith(fromCron("30 6 * * *"));
    expect(onRawCron).toHaveBeenCalledWith(false);
  });

  it("warns that an expression outside the picker's vocabulary changes when switching", () => {
    const onSched = vi.fn();
    render(<SchedulePicker {...base({ rawCron: true, crontab: "0 9 * * 1-5", onSched })} />);
    expect(screen.getByText(/can't be shown in the picker/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Use the simple picker" }));
    expect(onSched).not.toHaveBeenCalled();
  });
});

describe("scheduleRowProps", () => {
  it("labels the row by mode and points it at the control's id", () => {
    expect(scheduleRowProps(true, "job")).toMatchObject({ label: "Cron expression", htmlFor: "job-cron" });
    expect(scheduleRowProps(false)).toMatchObject({ label: "Repeat", htmlFor: "sched-period" });
  });
});

describe("SchedulePreview", () => {
  it("words a known expression and keeps the expression beside it", () => {
    const { container } = render(<p><SchedulePreview crontab="0 9 * * *" timezone="Asia/Ho_Chi_Minh" /></p>);
    expect(container.textContent).toMatch(/^Runs .*\(0 9 \* \* \*\) in Asia\/Ho_Chi_Minh\.$/);
  });

  it("shows an expression it cannot describe once, as itself", () => {
    const { container } = render(<p><SchedulePreview crontab="7 3 2 1 *" timezone="UTC" /></p>);
    expect(container.querySelectorAll("code")).toHaveLength(1);
  });
});

describe("TimezoneSelect", () => {
  it("keeps a stored zone the browser does not list as the shown value", () => {
    render(<TimezoneSelect id="tz" value="Mars/Olympus" onChange={() => {}} />);
    expect(screen.getByRole("combobox").textContent).toBe("Mars/Olympus");
  });
});
