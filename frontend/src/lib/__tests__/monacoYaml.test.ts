import { beforeEach, describe, expect, it, vi } from "vitest";

const configureMonacoYaml = vi.fn((..._a: unknown[]) => ({ update: vi.fn(), dispose: vi.fn(), getOptions: vi.fn() }));
vi.mock("monaco-yaml", () => ({ configureMonacoYaml: (...a: unknown[]) => configureMonacoYaml(...a) }));

const lowLevelCreateWebWorker = vi.fn((opts: unknown) => ({ opts }));
const monaco = { tag: "monaco", editor: { createWebWorker: lowLevelCreateWebWorker, other: "kept" } };

beforeEach(() => {
  vi.resetModules();
  lowLevelCreateWebWorker.mockClear();
  configureMonacoYaml.mockClear();
});

/** A fresh module per test: the instance is module state, as in the app. */
const load = () => import("@/lib/monacoYaml");

describe("ensureYaml", () => {
  it("studio_yaml_still_completes: configures monaco-yaml once, with completion and no schema", async () => {
    const { ensureYaml } = await load();
    ensureYaml(monaco as never);
    ensureYaml(monaco as never);
    expect(configureMonacoYaml).toHaveBeenCalledTimes(1);
    const [m, opts] = configureMonacoYaml.mock.calls[0] as [typeof monaco, Record<string, unknown>];
    expect(m.tag).toBe("monaco");
    expect(m.editor.other).toBe("kept");
    expect(opts).toMatchObject({ enableSchemaRequest: false, completion: true, hover: true, validate: true, schemas: [] });
  });
});

describe("the worker monaco-yaml starts", () => {
  it("comes from MonacoEnvironment by its label and is primed with its createData (monaco 0.56)", async () => {
    const posted: unknown[] = [];
    const worker = { postMessage: (m: unknown) => posted.push(m) };
    const getWorker = vi.fn(() => worker);
    (self as unknown as { MonacoEnvironment: unknown }).MonacoEnvironment = { getWorker };
    const { ensureYaml } = await load();
    ensureYaml(monaco as never);
    const passed = configureMonacoYaml.mock.calls[0][0] as { editor: { createWebWorker: (o: unknown) => unknown } };
    const createData = { completion: true };

    // monaco-worker-manager's call, in its pre-0.55 shape.
    passed.editor.createWebWorker({ label: "yaml", moduleId: "monaco-yaml/yaml.worker", createData });

    expect(getWorker).toHaveBeenCalledWith("monaco-yaml/yaml.worker", "yaml");
    // monaco 0.56's own signature: `{ worker }`, nothing else.
    const arg = lowLevelCreateWebWorker.mock.calls[0][0] as { worker: Promise<unknown> };
    expect(Object.keys(arg)).toEqual(["worker"]);
    await expect(arg.worker).resolves.toBe(worker);
    expect(posted).toEqual(["ignore", createData]);
  });
});

describe("the versions the worker adapter and the Vite alias were written for", () => {
  /**
   * `forMonacoYaml` (monacoYaml.ts) answers monaco-worker-manager 2.0.1's
   * `createWebWorker({ label, moduleId, createData })` with monaco 0.56's
   * `{ worker }`, and `vite.config.ts` aliases a file path inside monaco 0.56.
   * Both were verified in Chromium (W7a Task 4); jsdom cannot load Monaco, so no
   * unit test can tell whether they still hold after an upgrade. This one fails
   * on any upgrade instead, so that the browser check is redone.
   */
  it("are the installed ones", async () => {
    const { readFileSync } = await import("node:fs");
    const { resolve } = await import("node:path");
    const installed = (pkg: string) =>
      (JSON.parse(readFileSync(resolve(__dirname, `../../../node_modules/${pkg}/package.json`), "utf8")) as { version: string }).version;
    const expected = {
      "monaco-editor": "0.56.0",
      "@monaco-editor/react": "4.7.0",
      "monaco-worker-manager": "2.0.1",
      "monaco-yaml": "5.5.1",
    };
    const actual = Object.fromEntries(Object.keys(expected).map((p) => [p, installed(p)]));
    expect(
      actual,
      "A Monaco package changed version. Re-check in a browser that the Studio's YAML worker starts " +
        "(completion in a .yml file in dbt Studio, no \"Missing requestHandler\" in the console): the createWebWorker " +
        "adapter in lib/monacoYaml.ts and the editor.worker alias in vite.config.ts " +
        "were written for these versions. Then update this list.",
    ).toEqual(expected);
  });
});
