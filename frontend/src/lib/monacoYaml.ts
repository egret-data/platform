/**
 * `monaco-yaml` for dbt Studio: completion, hover and structural errors in `.yml` files.
 *
 * This module is reached ONLY through the `import()` in `monacoDbt.ts`, so
 * `monaco-yaml` gets its own lazy chunk. Its worker is wired where Monaco's
 * own is, in `src/lib/monaco.ts` (`label === "yaml"`).
 * `scripts/assert-monaco-lazy.mjs` fails if either reaches the entry chunk.
 *
 * One `configureMonacoYaml` instance for the app: configuring again stacks a
 * second instance that cannot be turned off.
 */
import type { Monaco } from "@monaco-editor/react";
import { configureMonacoYaml, type MonacoYaml } from "monaco-yaml";

let instance: MonacoYaml | null = null;

type WorkerRequest = { label: string; moduleId: string; createData: unknown };

/**
 * Monaco as `monaco-yaml` 5.5.1 expects it, with one call changed.
 *
 * `monaco-yaml`'s worker manager (`monaco-worker-manager` 2.0.1) starts its
 * worker with `monaco.editor.createWebWorker({ label, moduleId, createData })`,
 * the pre-0.55 signature. At monaco-editor 0.56 that function takes
 * `{ worker }` (`IInternalWebWorkerOptions`) and, given anything else, falls
 * back to an in-page worker with no YAML methods: every request then fails with
 * "Missing requestHandler or method: doValidation" and there is no completion,
 * hover or schema error at all. Measured in Chromium on this editor.
 *
 * So the call is answered the way monaco 0.56's own language workers do it
 * (`createWebWorker` in `monaco-editor/esm/vs/internal/common/workers.js`):
 * the worker comes from `MonacoEnvironment.getWorker` (`src/lib/monaco.ts`,
 * label `yaml`) and is primed with an "ignore" message, then `createData`.
 * Kestra, on the same versions, patches `monaco-worker-manager` to the same
 * effect (`kestra/ui/patches/monaco-worker-manager+2.0.1.patch`).
 */
function forMonacoYaml(monaco: Monaco): Monaco {
  const createWebWorker = ({ label, moduleId, createData }: WorkerRequest) => {
    const getWorker = self.MonacoEnvironment?.getWorker;
    if (!getWorker) throw new Error("MonacoEnvironment.getWorker is not set; src/lib/monaco.ts sets it.");
    const worker = Promise.resolve(getWorker(moduleId, label)).then((w) => {
      w.postMessage("ignore");
      w.postMessage(createData);
      return w;
    });
    return monaco.editor.createWebWorker({ worker });
  };
  return { ...monaco, editor: { ...monaco.editor, createWebWorker } };
}

/** The shared `monaco-yaml` instance with no schemas: structural errors, hover and completion. */
export function ensureYaml(monaco: Monaco): void {
  if (instance) return;
  instance = configureMonacoYaml(forMonacoYaml(monaco) as never, {
    enableSchemaRequest: false,
    completion: true,
    hover: true,
    validate: true,
    schemas: [],
  });
}
