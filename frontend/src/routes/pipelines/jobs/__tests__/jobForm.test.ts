import { describe, expect, it } from "vitest";
import { countText, fieldIssues, isTouched, jobValues, nextStartText, sentence, startState, tellToSend, zoneTime } from "../jobForm";
import { defaultOptions, ME, nextStartsOf } from "./fakeJobs";

const start = () => startState("Asia/Bangkok");

describe("the state of a new job", () => {
  it("starts daily at 06:00, with two more tries, tests on and me to be told", () => {
    const v = jobValues(start());
    expect(v).toEqual({ name: "", all_models: false, select: "", exclude: "", cron: "0 6 * * *", timezone: "Asia/Bangkok", retries: 2, tests: true });
    expect(start().tell).toEqual({ kind: "me" });
  });

  it("sends a pasted selector with line breaks as one line, and the name as typed", () => {
    const v = jobValues({ ...start(), name: "  Weekly Products ", select: "dim_products+\n  tag:daily\r\n" });
    expect(v.select).toBe("dim_products+ tag:daily");
    expect(v.name).toBe("Weekly Products");
  });

  it("sends no selection when all models are chosen, and keeps what was typed", () => {
    const state = { ...start(), select: "dim_products", allModels: true };
    expect(jobValues(state)).toMatchObject({ all_models: true, select: "" });
    expect(state.select).toBe("dim_products");
  });

  it("sends the written expression once the person writes cron", () => {
    expect(jobValues({ ...start(), rawCron: true, crontab: " */15 * * * * " }).cron).toBe("*/15 * * * *");
  });

  it("is touched by anything typed or chosen, and not by the zone it started with", () => {
    expect(isTouched(start(), start())).toBe(false);
    expect(isTouched({ ...start(), name: "a" }, start())).toBe(true);
    expect(isTouched({ ...start(), retries: 0 }, start())).toBe(true);
  });
});

describe("who is told", () => {
  const options = defaultOptions();

  it("is me: the first of the people", () => {
    expect(tellToSend({ kind: "me" }, options.tell)).toEqual({ kind: "person", user_id: ME.id });
  });

  it("is sent for nobody when it is not allowed, whatever was chosen before", () => {
    const off = { ...options.tell, allowed: false };
    expect(tellToSend({ kind: "me" }, off)).toBeUndefined();
    expect(tellToSend({ kind: "person", userId: "u2", name: "Minh Tran" }, off)).toBeUndefined();
    expect(tellToSend({ kind: "slack", channel: "#data" }, off)).toBeUndefined();
  });

  it("is not a Slack channel where there is no Slack", () => {
    expect(tellToSend({ kind: "slack", channel: "#data" }, { ...options.tell, slack: false })).toBeUndefined();
    expect(tellToSend({ kind: "slack", channel: " #data " }, options.tell)).toEqual({ kind: "slack", channel: "#data" });
  });
});

describe("words", () => {
  it("counts the models and names the first three", () => {
    const models = ["a", "b", "c", "d", "e"].map((name) => ({ name }));
    expect(countText({ count: 2, models: models.slice(0, 2) })).toBe("2 models: a, b");
    expect(countText({ count: 1, models: models.slice(0, 1) })).toBe("1 model: a");
    expect(countText({ count: 15, models })).toBe("15 models: a, b, c and 12 more");
    expect(countText({ count: 0, models: [] })).toBe("No model matches.");
  });

  it("says the next start in the zone of the job, not of the browser", () => {
    expect(nextStartText("2027-01-04T00:00:00Z", "Asia/Bangkok")).toBe("Next: Monday, Jan 4, 07:00, if it is deployed by then");
    expect(nextStartText("2027-01-04T00:00:00Z", "UTC")).toBe("Next: Monday, Jan 4, 00:00, if it is deployed by then");
    expect(nextStartText("2027-01-04T00:00:00Z", "Not/AZone")).toBeNull();
  });

  it("names a zone by its city", () => {
    expect(zoneTime("Asia/Bangkok")).toBe("Bangkok time");
    expect(zoneTime("America/Argentina/Buenos_Aires")).toBe("Buenos Aires time");
    expect(zoneTime("UTC")).toBe("UTC time");
  });

  it("makes a sentence of the server's message", () => {
    expect(sentence("enter a name")).toBe("Enter a name.");
    expect(sentence("A pipeline with this name exists.")).toBe("A pipeline with this name exists.");
    expect(sentence("`path:` cannot be used")).toBe("`path:` cannot be used.");
  });

  it("puts each issue at its field and keeps the unknown ones", () => {
    const issue = (field: string) => ({ field, code: "x", entry: null, message: field });
    const by = fieldIssues([issue("name"), issue("cron"), issue("pool"), issue("name")]);
    expect(by.name?.message).toBe("name");
    expect(by.cron?.message).toBe("cron");
    expect(by.other.map((i) => i.field)).toEqual(["pool"]);
  });
});

describe("the fake's next starts", () => {
  const first = (cron: string, zone: string) => nextStartText(nextStartsOf(cron, zone)[0], zone);

  it("follow the schedule in the job's zone", () => {
    expect(first("0 6 * * *", "Asia/Bangkok")).toBe("Next: Sunday, Jan 3, 06:00, if it is deployed by then");
    expect(first("30 9 * * 1", "Asia/Tokyo")).toBe("Next: Monday, Jan 4, 09:30, if it is deployed by then");
    expect(first("0 */6 * * *", "UTC")).toBe("Next: Saturday, Jan 2, 12:00, if it is deployed by then");
    expect(nextStartsOf("0 6 * * *", "UTC")).toHaveLength(2);
  });
});
