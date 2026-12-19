import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test, vi } from "vitest";
import {
  ReportFormatSelect,
  formatForTarget,
  reportFormatsFor,
} from "@/components/alerts/ReportFormatSelect";

async function optionsOf(kind: "dashboard" | "chart") {
  const user = userEvent.setup();
  render(<ReportFormatSelect id="f" targetKind={kind} value="pdf" onValueChange={vi.fn()} />);
  await user.click(screen.getByRole("combobox"));
  return (await screen.findAllByRole("option")).map((o) => o.textContent);
}

describe("report Format picker (KI-186)", () => {
  test("a dashboard target offers PNG and PDF only", async () => {
    expect(await optionsOf("dashboard")).toEqual(["PNG image", "PDF"]);
  });

  test("a chart target still offers CSV and Text", async () => {
    expect(await optionsOf("chart")).toEqual(["PNG image", "PDF", "CSV data", "Text"]);
  });

  test("picking an option reports its value", async () => {
    const user = userEvent.setup();
    const onValueChange = vi.fn();
    render(<ReportFormatSelect targetKind="chart" value="png" onValueChange={onValueChange} />);
    await user.click(screen.getByRole("combobox"));
    await user.click(await screen.findByRole("option", { name: "CSV data" }));
    expect(onValueChange).toHaveBeenCalledWith("csv");
  });

  test("switching to a dashboard moves csv/text to pdf and leaves valid formats", () => {
    expect(formatForTarget("dashboard", "csv")).toBe("pdf");
    expect(formatForTarget("dashboard", "text")).toBe("pdf");
    expect(formatForTarget("dashboard", "png")).toBe("png");
    expect(formatForTarget("chart", "csv")).toBe("csv");
    expect(reportFormatsFor("dashboard")).not.toContain("csv");
  });
});
