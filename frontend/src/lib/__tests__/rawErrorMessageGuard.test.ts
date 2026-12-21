// @vitest-environment node
// Guards QA S4: a raw API error.message must not come back into the UI. Every
// error-shaped `.message` access in frontend/src is flagged unless it is on the
// allowlist below with a reason; formatting helpers that sanitise go through
// errorText/describeError instead.
import { readdirSync, readFileSync } from "node:fs";
import { dirname, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const SRC_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

const RAW_ERROR_MESSAGE =
  /(?:\b(?:e|err|err2|error|ex|exc|apiError|cause)\b\s*(?:\?\.|\.)\s*message|\.\s*error\s*(?:\?\.|\.)\s*message|\(\s*(?:e|err|err2|error|ex)\s+as\s+(?:Error|ApiError)\s*\)\s*\??\.\s*message)\b/;

const ALLOWLIST: Record<string, string[]> = {
  "src/components/perm/SubjectExplain.tsx": ["NO_PRINCIPAL_NAMED.exec(error.message)"],
  "src/components/dbt/dbtErrors.ts": [
    "/\\blimit\\b/i.test(error.message)",
    "return error instanceof Error && error.message.trim() ? error.message.trim() : null;",
    'const raw = error instanceof Error ? error.message.trim() : "";',
  ],
  "src/components/sqllab/permissionMessage.ts": [
    "err.message.trim().toLowerCase()",
    'const message = err instanceof Error ? err.message.trim() : "";',
  ],
  "src/components/workflows/editor/useServerValidation.ts": ["parseErrorFinding(err.message)"],
  "src/components/workflows/run/inputModel.ts": [
    "return { error: e instanceof Error ? e.message : String(e) };",
    "This is not valid JSON: ${e instanceof Error ? e.message : String(e)}",
    "outcome.errors.map((e) => e.message)",
  ],
  "src/components/workflows/namespaces/files/nsFilesApi.ts": [
    "const server = e instanceof Error && e.message ?",
  ],
  "src/components/workflows/namespaces/files/NamespaceFiles.tsx": [
    "serverSentence(root.error.message)",
    "serverSentence(e.message)",
  ],
  "src/components/workflows/namespaces/NamespaceKvTab.tsx": [
    "const server = error instanceof Error && error.message ? error.message.replace",
  ],
  "src/components/workflows/namespaces/kv/kvApi.ts": [
    "const server = e instanceof Error && e.message ?",
  ],
  "src/components/workflows/namespaces/kv/kvValue.ts": [
    "This is not valid JSON (${e instanceof Error ? e.message",
  ],
  "src/api/client.ts": ["j.error.message"],
  "src/api/policies.ts": ['const msg = err.message || "";'],
  "src/lib/apps/failures.ts": ["const detail = (err as Error)?.message;"],
  "src/lib/errorText.ts": ["network request failed/i.test(e.message)"],
  "src/routes/dbt/pipelines/pipelineModel.ts": ["isPlain(e.message) ? e.message"],
  "src/routes/dbt/pipelines/editorModel.ts": ["readable(err.message)"],
  "src/routes/dbt/pipelines/PipelineEditorPage.tsx": ["syntaxPlace(e.message)"],
  "src/routes/governance/service-accounts/MembershipSection.tsx": [
    'if (e.message && e.message !== "Conflict"',
    "return e.message;",
    'return e instanceof Error && e.message ? e.message : "The change could not be saved.',
  ],
  "src/routes/governance/service-accounts/credentialErrors.ts": [
    '["Forbidden", "Conflict", "Bad Request", ""].includes(e.message)',
    "if (!bare) return e.message;",
    'return e instanceof Error && e.message ? e.message : "The change could not be saved.',
  ],
  "src/routes/explore/dataapi/detail/TryIt.tsx": [
    'message: typeof e.message === "string" ? e.message : undefined,',
  ],
  "src/routes/control-plane/config/RawJsonField.tsx": [
    'setError((e as Error).message || "Invalid JSON");',
  ],
  "src/routes/control-plane/catalogs/CatalogCreate.tsx": [
    'parseAdvancedIssue((e as ApiError).message ?? "")',
  ],
  "src/routes/control-plane/catalogs/ConfigurationTab.tsx": [
    "That is not valid JSON, so the form cannot take it over: ${(e as Error).message}",
    "That is not valid JSON: ${(e as Error).message}",
  ],
  "src/routes/control-plane/SecretConsumers.tsx": ["/in use/i.test(e.message)"],
};

function sourceFiles(dir: string): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = resolve(dir, entry.name);
    const rel = relative(SRC_ROOT, full).split(sep).join("/");
    if (entry.isDirectory()) {
      if (entry.name === "__tests__" || rel === "api/generated") continue;
      files.push(...sourceFiles(full));
    } else if (/\.(ts|tsx)$/.test(entry.name) && !/\.test\./.test(entry.name) && !entry.name.endsWith(".d.ts")) {
      files.push(full);
    }
  }
  return files;
}

describe("raw API error.message guard", () => {
  it("matches the raw error.message shapes and ignores text that does not access one", () => {
    for (const line of [
      "toast.error(e.message);",
      "onError: (err) => setError(err.message ?? 'Failed')",
      "{query.error?.message ?? 'the request failed'}",
      "const raw = (e as Error).message;",
      "setError((err as Error).message);",
      "const issue = parseAdvancedIssue((e as ApiError).message ?? '');",
      "setNotice(error.message);",
    ]) {
      expect(RAW_ERROR_MESSAGE.test(line), line).toBe(true);
    }
    for (const line of [
      "toast.error(errorText(e, 'Failed'));",
      "{errorText(query.error, 'Could not load.')}",
      "const msg = messageOf(e);",
      "const { message } = body;",
    ]) {
      expect(RAW_ERROR_MESSAGE.test(line), line).toBe(false);
    }
  });

  it("has no raw error.message outside the allowlist", () => {
    const violations: string[] = [];
    const used = new Set<string>();
    for (const file of sourceFiles(SRC_ROOT)) {
      const rel = `src/${relative(SRC_ROOT, file).split(sep).join("/")}`;
      const allowed = ALLOWLIST[rel] ?? [];
      readFileSync(file, "utf8")
        .split(/\r?\n/)
        .forEach((line, i) => {
          const trimmed = line.trim();
          if (!trimmed || trimmed.startsWith("//") || trimmed.startsWith("*") || trimmed.startsWith("/*") || trimmed.startsWith("*/")) return;
          if (!RAW_ERROR_MESSAGE.test(line)) return;
          const hit = allowed.find((snippet) => line.includes(snippet));
          if (hit) {
            used.add(`${rel} :: ${hit}`);
            return;
          }
          violations.push(`${rel}:${i + 1}: ${trimmed}`);
        });
    }
    expect(violations, "raw error.message not in the guard allowlist").toEqual([]);
    const stale = Object.entries(ALLOWLIST).flatMap(([file, snippets]) =>
      snippets.map((snippet) => `${file} :: ${snippet}`).filter((key) => !used.has(key)),
    );
    expect(stale, "stale allowlist entries to remove").toEqual([]);
  });
});
