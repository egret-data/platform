import { describe, expect, it } from "vitest";
import { renderSubject, SUBJECT_TOKENS } from "@/lib/subjectTemplate";

const at = new Date(2026, 0, 5, 9, 7, 3);

describe("SUBJECT_TOKENS", () => {
  it("lists the eight tokens the editor offers, in order", () => {
    expect(SUBJECT_TOKENS.map((t) => t.token)).toEqual([
      "date",
      "time",
      "datetime",
      "day",
      "month",
      "year",
      "weekday",
      "name",
    ]);
  });
});

describe("renderSubject", () => {
  it("substitutes every token with the value for the given time and name", () => {
    expect(renderSubject("{{date}}", "Daily revenue", at)).toBe("2026-01-05");
    expect(renderSubject("{{time}}", "Daily revenue", at)).toBe("09:07");
    expect(renderSubject("{{datetime}}", "Daily revenue", at)).toBe("2026-01-05 09:07");
    expect(renderSubject("{{day}}", "Daily revenue", at)).toBe("05");
    expect(renderSubject("{{month}}", "Daily revenue", at)).toBe("01");
    expect(renderSubject("{{year}}", "Daily revenue", at)).toBe("2026");
    expect(renderSubject("{{weekday}}", "Daily revenue", at)).toBe("Monday");
    expect(renderSubject("{{name}}", "Daily revenue", at)).toBe("Daily revenue");
  });

  it("zero-pads a single-digit day, month, hour and minute", () => {
    expect(renderSubject("{{day}}/{{month}} {{time}}", "x", at)).toBe("05/01 09:07");
  });

  it("leaves a two-digit day, month, hour and minute as they are", () => {
    const later = new Date(2026, 10, 26, 18, 45, 0);
    expect(renderSubject("{{datetime}} {{weekday}}", "x", later)).toBe("2026-11-26 18:45 Thursday");
  });

  it("substitutes tokens inside surrounding text and repeats", () => {
    expect(renderSubject("[{{name}}] {{date}} / {{name}}", "Orders", at)).toBe(
      "[Orders] 2026-01-05 / Orders",
    );
  });

  it("allows whitespace inside the braces", () => {
    expect(renderSubject("{{ name }} on {{  date  }}", "Orders", at)).toBe("Orders on 2026-01-05");
  });

  it("leaves an unknown token verbatim", () => {
    expect(renderSubject("{{unknown}} for {{name}}", "Orders", at)).toBe("{{unknown}} for Orders");
    expect(renderSubject("{{ hour }}", "Orders", at)).toBe("{{ hour }}");
  });

  it("returns a template without tokens unchanged", () => {
    expect(renderSubject("Weekly digest", "Orders", at)).toBe("Weekly digest");
  });
});
