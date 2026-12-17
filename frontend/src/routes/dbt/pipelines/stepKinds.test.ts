import { describe, expect, it } from "vitest";
import { ENGINE_TYPES } from "@/components/dbt/__tests__/fakePipelines";
import { issueWhere, newStep, issueText, setNotifyChannel, setParam, stepSummary } from "./editorModel";
import {
  defaultParams, disabledText, rendersTemplates, engineIssueText, engineSummary, groupTypes, integerProblem, kindOfType, linesToList, linesToMap, mapToLines, schemaFields, timeoutBounds,
  ENGINE_ISSUE_TEXT, runErrorText, WAIT_OBJECT_PERMISSIONS_DOCS_URL,
} from "./stepKinds";

const schema = (type: string) => ENGINE_TYPES.find((t) => t.type === type)!.params_schema;
const issue = (code: string, path: string, message = "") => ({ code, path, message });

describe("step kinds", () => {
  it("groups types by kind in a fixed order and drops empty groups", () => {
    const g = groupTypes([
      { kind: "wait" as const, type: "wait.time" }, { kind: "dbt" as const, type: "dbt.build" }, { kind: "sql" as const, type: "sql.query" }, { kind: "wait" as const, type: "wait.sql" },
    ]);
    expect(g.map((x) => x.kind)).toEqual(["dbt", "sql", "wait"]);
    expect(g[2].items.map((i) => i.type)).toEqual(["wait.time", "wait.sql"]);
  });

  it("knows the kind of a type, for a run the server did not label", () => {
    expect(kindOfType("sql.query")).toBe("sql");
    expect(kindOfType("wait.http")).toBe("wait");
    expect(kindOfType("wait_asset")).toBe("asset");
    expect(kindOfType("notify")).toBe("notify");
    expect(kindOfType("dbt.build")).toBe("dbt");
    expect(kindOfType("nonsense")).toBeNull();
    expect(kindOfType(null)).toBeNull();
  });

  it("shows the variable help for every kind with rendered text, dbt and notify included", () => {
    for (const t of ["dbt.build", "dbt.source_freshness", "wait_asset", "notify", "sql.query", "wait.http"]) expect(rendersTemplates(t)).toBe(true);
    expect(rendersTemplates("nonsense")).toBe(false);
    expect(rendersTemplates(null)).toBe(false);
  });

  it("says why a type is off in words, never as a raw code", () => {
    expect(disabledText("kind_not_supported")).toBe("Not available on this server yet");
    expect(disabledText("something_new")).toBe("Not available here");
    expect(disabledText(null)).toBe("");
  });

  it.each([
    ["sql.query", 300, 3600], ["http.request", 60, 600], ["wait.time", 3600, 172800], ["wait.sql", 3600, 172800], ["wait.http", 3600, 172800], ["script.container", 600, 3600],
  ])("%s starts with timeout_s %i and blocks above %i", (type, def, max) => {
    expect(timeoutBounds(schema(type))).toEqual({ max, default: def });
    expect(defaultParams(schema(type))).toEqual({ timeout_s: def });
    const step = newStep(type as never, [], schema(type));
    expect(step.params).toEqual({ timeout_s: def });
    expect(step.id).toBe(type.replace(".", "_"));
  });

  it("draws the fields of sql.query from its schema: required first, time limit last", () => {
    const f = schemaFields(schema("sql.query"));
    expect(f.map((x) => x.key)).toEqual(["connection", "catalog", "sql", "timeout_s"]);
    expect(f.find((x) => x.key === "sql")).toMatchObject({ kind: "text", required: true, label: "SQL" });
    expect(f.find((x) => x.key === "catalog")).toMatchObject({ kind: "string", required: true });
  });

  it("draws wait.http from its schema: headers as a map, json_path as text, and leaves json_equals (no type) out", () => {
    const f = schemaFields(schema("wait.http"));
    expect(f.map((x) => [x.key, x.kind, x.required])).toEqual([
      ["url", "string", true], ["interval_s", "integer", true], ["headers", "map", false], ["expect", "ints", false], ["json_path", "string", false], ["soft_fail", "boolean", false], ["timeout_s", "integer", true],
    ]);
    expect(f.find((x) => x.key === "interval_s")).toMatchObject({ min: 30, max: 86400 });
  });

  it("draws lists, maps and status codes as their own boxes", () => {
    expect(schemaFields(schema("http.request")).map((x) => [x.key, x.kind])).toEqual([
      ["method", "enum"], ["url", "string"], ["headers", "map"], ["body", "text"], ["expect", "ints"], ["timeout_s", "integer"],
    ]);
    expect(schemaFields(schema("script.container")).map((x) => [x.key, x.kind])).toEqual([["image", "string"], ["commands", "list"], ["env", "map"], ["timeout_s", "integer"]]);
  });

  it("leaves out a property it cannot draw, and a dbt schema has no time limit", () => {
    expect(schemaFields({ type: "object", properties: { vars: { type: "object" }, select: { type: "string" } } }).map((x) => x.key)).toEqual(["select"]);
    expect(timeoutBounds({ type: "object" })).toBeNull();
    expect(schemaFields(undefined)).toEqual([]);
  });

  it("checks a whole number against its bounds", () => {
    expect(integerProblem("5000", 1, 3600, true)).toBe("At most 3600 seconds (1 h).");
    expect(integerProblem("0", 1, 3600, true)).toBe("At least 1.");
    expect(integerProblem("1.5", 1, 3600, true)).toBe("Enter a whole number.");
    expect(integerProblem("", 1, 3600, true)).toBe("Enter a whole number.");
    expect(integerProblem("3600", 1, 3600, true)).toBeNull();
    expect(integerProblem("20", 30, undefined, true)).toBe("At least 30.");
  });

  it("turns lines into lists and maps and back", () => {
    expect(linesToList("echo a\n\n  echo b  \n")).toEqual(["echo a", "echo b"]);
    expect(linesToMap("Accept: application/json\nX-Id:  7\nnoseparator", ":")).toEqual({ Accept: "application/json", "X-Id": "7" });
    expect(linesToMap("A=1\nURL=http://x?a=b", "=")).toEqual({ A: "1", URL: "http://x?a=b" });
    expect(mapToLines({ Accept: "text/plain" }, ":")).toBe("Accept: text/plain");
    expect(mapToLines(undefined, "=")).toBe("");
  });

  it("gives a sentence for each code of the new kinds, with the server's backticks replaced", () => {
    expect(issueText(issue("timeout_required", "steps[0].params.timeout_s", "`sql.query` needs `timeout_s` (at most 3600)"))).toBe("Set a time limit in seconds.");
    expect(issueText(issue("kind_not_supported", "steps[0].type", "`sql.query` cannot run in this build"))).toContain("cannot run on this server yet");
    expect(issueText(issue("limit_exceeded", "steps[0].params.timeout_s", "timeout_s is 1 to 3600"))).toContain("time limit is outside");
    for (const c of ["connection_unknown", "connection_not_permitted", "host_not_allowed", "http_url_origin_templated", "template_not_rendered_here", "script_disabled", "image_not_allowed"]) {
      const t = engineIssueText(issue(c, "steps[0].params.x"));
      expect(t, c).toBeTruthy();
      expect(t, c).not.toContain("_");
    }
    expect(engineIssueText(issue("template_not_rendered_here", "steps[0].params.headers.X"))).toContain("headers, env or commands");
    // `limit_exceeded` elsewhere (too many steps) keeps the server's own words.
    expect(engineIssueText(issue("limit_exceeded", "steps"))).toBeNull();
  });

  it("summarises a step of a new kind on one line", () => {
    expect(engineSummary("sql.query", { connection: "wh", timeout_s: 300 })).toBe("wh · up to 5 min");
    expect(engineSummary("http.request", { url: "https://x", timeout_s: 60 })).toBe("GET https://x · up to 1 min");
    expect(engineSummary("wait.time", { until: "06:30" })).toBe("until 06:30");
    expect(engineSummary("script.container", {})).toBe("no image yet");
    expect(engineSummary("wait.object", { location: "raw-landing", key: "orders/{{ ds }}/_SUCCESS", timeout_s: 14400 })).toBe("raw-landing / orders/{{ ds }}/_SUCCESS · up to 4 h");
    expect(engineSummary("wait.object", {})).toBe("no location yet / no key yet");
    expect(engineSummary("wait.object", { location: "lake", key: "a".repeat(200) })).toContain("…");
  });

  it("draws wait.object from its schema, with soft_fail as a checkbox and the time limit last", () => {
    const f = schemaFields(schema("wait.object"));
    expect(f.map((x) => [x.key, x.kind, x.required])).toEqual([
      ["location", "string", true], ["key", "text", true], ["interval_s", "integer", true],
      ["min_size_bytes", "integer", false], ["soft_fail", "boolean", false], ["timeout_s", "integer", true],
    ]);
    expect(f.find((x) => x.key === "soft_fail")).toMatchObject({ label: "Skip the rest if this times out", default: false });
    expect(f.find((x) => x.key === "location")).toMatchObject({ label: "Storage location" });
    expect(f.find((x) => x.key === "key")).toMatchObject({ label: "Object key or prefix (ends with /)" });
    expect(f.find((x) => x.key === "min_size_bytes")).toMatchObject({ label: "Minimum size (bytes)", min: 1, max: 1099511627776 });
    expect(timeoutBounds(schema("wait.object"))).toEqual({ max: 172800, default: 3600 });
  });

  it("gives a sentence for the wait.object codes, not a raw code", () => {
    for (const c of ["location_unknown", "location_not_permitted", "key_invalid"]) {
      const t = engineIssueText(issue(c, "steps[0].params.location"));
      expect(t, c).toBeTruthy();
      expect(t, c).not.toContain("_");
    }
    expect(issueText(issue("param_invalid", "steps[0].params.key", "`key` is required"))).toBe("key is required");
  });

  it("words key_invalid the same as the server's validation message", () => {
    const server = "key is a plain object key: no .. or empty segment, no backslash";
    expect(ENGINE_ISSUE_TEXT.key_invalid).toBe(server);
    expect(engineIssueText(issue("key_invalid", "steps[0].params.key", server))).toBe(server);
    expect(runErrorText("key_invalid")).toMatchObject({ text: server, code: "key_invalid", known: true });
  });

  it("picks location_not_permitted by path: location lacks platform storage:read, key uses a reserved prefix", () => {
    const loc = engineIssueText(issue("location_not_permitted", "steps[0].params.location"))!;
    const key = engineIssueText(issue("location_not_permitted", "steps[0].params.key"))!;
    expect(loc).toContain("storage:read");
    expect(loc).not.toContain("prefix");
    expect(loc).not.toContain("this workspace's storage");
    expect(key).toContain("prefix");
    expect(key).not.toContain("storage:read");
    expect(key).not.toContain("this workspace's storage");
  });

  it("starts a new wait.object with the check interval and the schema time limit, and writes soft_fail only when true", () => {
    const step = newStep("wait.object" as never, [], schema("wait.object"));
    expect(step.params).toEqual({ interval_s: 60, timeout_s: 3600 });
    expect(step.id).toBe("wait_object");
    expect(setParam({ name: "p", steps: [step] }, 0, "soft_fail", true).steps[0].params).toEqual({ interval_s: 60, timeout_s: 3600, soft_fail: true });
    expect(setParam({ name: "p", steps: [step] }, 0, "soft_fail", undefined).steps[0].params).toEqual({ interval_s: 60, timeout_s: 3600 });
    expect(setParam({ name: "p", steps: [step] }, 0, "soft_fail", false).steps[0].params).toEqual({ interval_s: 60, timeout_s: 3600 });
  });

  it("starts a new notify step on email and drops channel keys when switching", () => {
    expect(newStep("notify", []).params).toEqual({ channel: "email" });
    expect(setNotifyChannel({ channel: "email", to: "ops@x.test", message: "hi", when: "success" }, "webhook")).toEqual({
      channel: "webhook", message: "hi", when: "success",
    });
    expect(setNotifyChannel({ channel: "webhook", url: "https://hooks.example.com/x", secret: "PAGER_KEY", message: "hi", when: "always" }, "slack")).toEqual({
      channel: "slack", message: "hi", when: "always",
    });
  });

  it("summarises notify steps in words without showing a webhook URL", () => {
    expect(stepSummary({ type: "notify", params: { channel: "slack", to: "#ops" } } as never)).toBe("Slack #ops, on failure");
    const webhook = stepSummary({ type: "notify", params: { channel: "webhook", url: "https://h.test/services/T0K3N", when: "always" } } as never);
    expect(webhook).toBe("Webhook h.test, always");
    expect(webhook).not.toContain("T0K3N");
    expect(stepSummary({ type: "notify", params: { channel: "email", to: "ops@x.test", when: "success" } } as never)).toBe("Email ops@x.test, on success");
  });

  it("gives the wait.object run error codes their sentences, keeps the raw code, and leaves other errors alone", () => {
    const permitted = runErrorText("location_not_permitted")!;
    expect(permitted).toMatchObject({
      text: "The run-as service account of this environment lacks the platform storage:read permission. A platform admin must grant it (for example the data_steward role).",
      code: "location_not_permitted",
      known: true,
      docsUrl: WAIT_OBJECT_PERMISSIONS_DOCS_URL,
    });
    expect(permitted.docsUrl).toContain("dbt-studio/pipelines#storage-permissions-for-waitobject");
    expect(runErrorText("location_unknown")).toMatchObject({ text: ENGINE_ISSUE_TEXT.location_unknown, code: "location_unknown", known: true });
    expect(runErrorText("key_invalid")).toMatchObject({ text: ENGINE_ISSUE_TEXT.key_invalid, code: "key_invalid", known: true });
    expect(runErrorText("storage_unavailable")).toMatchObject({
      text: "The storage could not be reached after three tries. Check the storage connection, then rerun.",
      code: "storage_unavailable",
      known: true,
    });
    expect(runErrorText("location_unknown")!.docsUrl).toBeUndefined();
    expect(runErrorText("storage_unavailable")!.docsUrl).toBeUndefined();
  });

  it("keeps an unknown run error code as its text, and treats an empty or null error as none", () => {
    expect(runErrorText("  some FNORD smell ")).toEqual({ text: "some FNORD smell", code: "some FNORD smell", known: false });
    expect(runErrorText("some_unknown_code")).toEqual({ text: "some_unknown_code", code: "some_unknown_code", known: false });
    expect(runErrorText("some_unknown_code")!.docsUrl).toBeUndefined();
    for (const empty of ["", "   ", null, undefined]) expect(runErrorText(empty), String(empty)).toBeNull();
  });

  it("gives the new notify issue codes their sentences", () => {
    expect(engineIssueText(issue("slack_not_configured", "steps[0].params.to"))).toBe("This workspace has no Slack app yet. The step fails when it runs until an administrator sets one up in Settings, Notifications.");
    expect(engineIssueText(issue("secret_not_permitted", "steps[0].params.secret"))).toBe("Using a secret needs the workflow:use_secrets permission.");
  });

  it("gives the asset condition issue codes their sentences and the YAML path", () => {
    expect(engineIssueText(issue("asset_condition_empty", "steps[0].params.condition"))).toBe("An all or any condition needs at least one asset.");
    expect(engineIssueText(issue("asset_condition_empty", "steps[0].params.condition.all", "`all` needs at least one condition"))).toBe("An all or any condition needs at least one asset.");
    expect(engineIssueText(issue("asset_condition_empty", "triggers[0].condition", "give `asset` or `condition`"))).toBe("Give an asset or a condition.");
    expect(engineIssueText(issue("asset_condition_too_deep", "steps[0].params.condition"))).toBe("A condition can nest at most four levels deep.");
    expect(engineIssueText(issue("asset_condition_too_large", "triggers[0].condition"))).toBe("A condition can have at most 32 assets.");
    expect(engineIssueText(issue("asset_condition_ambiguous", "steps[1].params.condition"))).toBe("Use either asset or condition, not both; a condition node is one of asset, all or any.");
    expect(engineIssueText(issue("asset_unknown", "steps[0].params.condition.all[0]", "`ext.foo` is not a declared external asset"))).toBe("ext.foo is not a declared external asset");
    expect(engineIssueText(issue("asset_unknown", "triggers[0].condition", "some_internal_code"))).toBe("Name an asset, or declare the external asset in this project first.");
    for (const code of ["asset_condition_empty", "asset_condition_too_deep", "asset_condition_too_large", "asset_condition_ambiguous"]) {
      const text = engineIssueText(issue(code, "steps[0].params.condition"))!;
      expect(text).toBeTruthy();
      expect(text).not.toMatch(/[`_]/);
    }
    const spec = { name: "p", steps: [{ id: "wait_inputs", type: "wait_asset" }, { id: "build", type: "dbt.build" }] } as never;
    expect(issueWhere({ code: "asset_condition_empty", path: "steps[0].params.condition", message: "" }, spec)).toBe("Step wait_inputs · steps[0].params.condition");
    expect(issueWhere({ code: "asset_condition_too_deep", path: "triggers[0].condition.all[0]", message: "" }, spec)).toBe("triggers[0].condition.all[0]");
  });
});
