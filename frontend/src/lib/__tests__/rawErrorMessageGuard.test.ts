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

const ERROR_IDENT = "(?:e|e2|err|err1|err2|err3|error|error1|error2|ex|exc|exception|apiError|apiErr|cause)";

const RAW_ERROR_MESSAGE = new RegExp(
  [
    `\\b${ERROR_IDENT}\\b\\s*(?:\\?\\.|\\.)\\s*message\\b`,
    String.raw`\.\s*error\s*(?:\?\.|\.)\s*message\b`,
    String.raw`\(\s*` + ERROR_IDENT + String.raw`\s+as\s+[^()\n]+\s*\)\s*\??\.\s*message\b`,
    String.raw`\{\s*[^}]*\bmessage\b[^}]*\}\s*=\s*` + ERROR_IDENT + String.raw`\b`,
    String.raw`\bString\(\s*` + ERROR_IDENT + String.raw`\s*\)`,
    String.raw`\$\{\s*` + ERROR_IDENT + String.raw`\s*\}`,
  ].join("|"),
);

interface AllowEntry {
  snippet: string;
  reason: string;
}

const ALLOWLIST: Record<string, AllowEntry[]> = {
  "src/components/perm/SubjectExplain.tsx": [
    {
      snippet: "NO_PRINCIPAL_NAMED.exec(error.message)",
      reason: "Matches a fixed server phrase to detect an unknown principal; the text is never shown.",
    },
  ],
  "src/components/dbt/dbtErrors.ts": [
    {
      snippet: "/\\blimit\\b/i.test(error.message)",
      reason: "Detects the preview row-limit 400 so it can be reworded; the text is never shown.",
    },
    {
      snippet: 'const text = error instanceof Error ? error.message.trim() : "";',
      reason: "serverText reads the message only to filter it through looksRaw before display.",
    },
    {
      snippet: 'const raw = error instanceof Error ? error.message.trim() : "";',
      reason: "pushFailure keeps the raw git stderr in its separate untranslated detail field.",
    },
  ],
  "src/components/sheets/grid/sheet/sheetOpsErrors.ts": [
    {
      snippet: 'const touched = kind === "touched" || (kind !== "filled" && /\\btouch/i.test(error.message));',
      reason: "Fallback only, for a server that sends no details.kind: tells the two 413 sheet_too_large limits apart; the text is never shown, the numbers come from details.",
    },
  ],
  "src/components/sqllab/permissionMessage.ts": [
    {
      snippet: "err.message.trim().toLowerCase()",
      reason: "Lower-cases the message to classify a bare forbidden refusal, never to display it.",
    },
    {
      snippet: 'const message = err instanceof Error ? err.message.trim() : "";',
      reason: "Reads the message to classify and reword a refused SQL Lab call.",
    },
  ],
  "src/components/workflows/editor/useServerValidation.ts": [
    {
      snippet: "parseErrorFinding(err.message)",
      reason: "Parses the 400 validation message into structured findings shown by field.",
    },
  ],
  "src/components/workflows/editor/SchemaUnavailable.tsx": [
    {
      snippet: "could not be loaded{error ? ` (${error})`",
      reason: "Prop is already sanitised by errorText in useFlowSchema and shown as a parenthetical detail.",
    },
  ],
  "src/components/workflows/run/inputModel.ts": [
    {
      snippet: "return { error: e instanceof Error ? e.message : String(e) };",
      reason: "Builds a local JSON-parse error for the form, not an API response.",
    },
    {
      snippet: "This is not valid JSON: ${e instanceof Error ? e.message : String(e)}",
      reason: "Shows the local JSON.parse failure beside the input.",
    },
    {
      snippet: "outcome.errors.map((e) => e.message)",
      reason: "Joins locally produced input validation errors.",
    },
  ],
  "src/components/workflows/namespaces/files/nsFilesApi.ts": [
    {
      snippet: 'const server = e instanceof Error && e.message ? e.message.replace(/^conflict:\\s*/i, "")',
      reason: "Reads the conflict text to build a reworded namespace-file refusal sentence.",
    },
  ],
  "src/components/workflows/namespaces/files/NamespaceFiles.tsx": [
    {
      snippet: "serverSentence(root.error.message)",
      reason: "Passes the message through serverSentence, which rewords it before display.",
    },
    {
      snippet: "serverSentence(e.message)",
      reason: "Passes the message through serverSentence, which rewords it before display.",
    },
  ],
  "src/components/workflows/namespaces/NamespaceKvTab.tsx": [
    {
      snippet: 'const server = error instanceof Error && error.message ? error.message.replace(/\\.$/, "")',
      reason: "Reads the 400 message to build the reworded KV namespace refusal.",
    },
  ],
  "src/components/workflows/namespaces/kv/kvApi.ts": [
    {
      snippet: 'const server = e instanceof Error && e.message ? e.message.replace(/\\.$/, "")',
      reason: "Reads the message to build a reworded KV refusal sentence.",
    },
  ],
  "src/components/workflows/namespaces/kv/kvValue.ts": [
    {
      snippet: "This is not valid JSON (${e instanceof Error ? e.message",
      reason: "Shows the local JSON.parse failure beside the editor.",
    },
  ],
  "src/components/workflows/namespaces/kv/KvEditDrawer.tsx": [
    {
      snippet: "`${help} ${error}`",
      reason: "Interpolates a help-text string, not an error object.",
    },
  ],
  "src/api/client.ts": [
    {
      snippet: "j.error.message",
      reason: "Parses the API error envelope into an ApiError; the text is not rendered here.",
    },
  ],
  "src/api/policies.ts": [
    {
      snippet: 'const msg = err.message || "";',
      reason: "compilerOwnedConflict strips the wire prefix after looksRaw rejects raw bodies.",
    },
  ],
  "src/lib/apps/failures.ts": [
    {
      snippet: "const detail = (err as Error)?.message;",
      reason: "Keeps the detail only for a fixed published-version phrase check, never displays it.",
    },
  ],
  "src/lib/describeError.ts": [
    {
      snippet: 'typeof (err as { message?: unknown }).message === "string"',
      reason: "Reads the message into the details disclosure only after the type check.",
    },
    {
      snippet: "(err as { message: string }).message.trim()",
      reason: "Reads the message into the details disclosure only after the type check.",
    },
  ],
  "src/lib/errorText.ts": [
    {
      snippet: "network request failed/i.test(e.message)",
      reason: "Tests the browser TypeError wording to detect a network failure.",
    },
    {
      snippet: "(e as { message?: unknown }).message",
      reason: "messageOf reads the message field generically so errorText can sanitise it.",
    },
  ],
  "src/routes/dbt/pipelines/pipelineModel.ts": [
    {
      snippet: "isPlain(e.message) ? e.message",
      reason: "Returns the message only after isPlain accepts it as a readable sentence.",
    },
  ],
  "src/routes/dbt/pipelines/editorModel.ts": [
    {
      snippet: "readable(err.message)",
      reason: "Checks readable() before returning the server's validation sentence.",
    },
    {
      snippet: "exclude ${ex}",
      reason: "Interpolates the exclude selector variable, not an error.",
    },
  ],
  "src/routes/dbt/pipelines/PipelineEditorPage.tsx": [
    {
      snippet: "syntaxPlace(e.message)",
      reason: "Passes the message through syntaxPlace, which extracts only a line and column.",
    },
  ],
  "src/routes/governance/service-accounts/MembershipSection.tsx": [
    {
      snippet: "const message = e.message;",
      reason: "Copies the server sentence only after the bare-phrase checks that follow it.",
    },
    {
      snippet: 'return e instanceof Error && e.message ? e.message : "The change could not be saved.',
      reason: "Shows a non-API Error's sentence, or the fixed fallback.",
    },
  ],
  "src/routes/governance/service-accounts/credentialErrors.ts": [
    {
      snippet: "const message = e.message;",
      reason: "Copies the server sentence only after the bare-phrase checks that follow it.",
    },
    {
      snippet: 'return e instanceof Error && e.message ? e.message : "The change could not be saved.',
      reason: "Shows a non-API Error's sentence, or the fixed fallback.",
    },
  ],
  "src/routes/explore/dataapi/detail/TryIt.tsx": [
    {
      snippet: 'message: typeof e.message === "string" ? e.message : undefined,',
      reason: "Extracts the Try It refusal field gated on the HTTP status, not on the message.",
    },
  ],
  "src/routes/control-plane/config/RawJsonField.tsx": [
    {
      snippet: 'setError((e as Error).message || "Invalid JSON");',
      reason: "Shows the local JSON.parse error beside the JSON field.",
    },
  ],
  "src/routes/control-plane/catalogs/CatalogCreate.tsx": [
    {
      snippet: 'parseAdvancedIssue((e as ApiError).message ?? "")',
      reason: "Parses the message for an issue path/field; the error box uses errorText.",
    },
  ],
  "src/routes/control-plane/catalogs/ConfigurationTab.tsx": [
    {
      snippet: "That is not valid JSON, so the form cannot take it over: ${(e as Error).message}",
      reason: "Shows the local JSON.parse failure beside the JSON editor.",
    },
    {
      snippet: "That is not valid JSON: ${(e as Error).message}",
      reason: "Shows the local JSON.parse failure beside the JSON editor.",
    },
  ],
  "src/routes/control-plane/SecretConsumers.tsx": [
    {
      snippet: "/in use/i.test(e.message)",
      reason: "Tests the message for the in-use phrase to choose a toast, never shows it.",
    },
  ],
  "src/routes/control-plane/catalogs/kinds/forms.tsx": [
    {
      snippet: "cc-generic-${e}",
      reason: "Template interpolates the engine loop variable, not an error.",
    },
    {
      snippet: "advanced.${e}.${required}",
      reason: "Template builds a form validation path from the engine loop variable.",
    },
    {
      snippet: "secret_properties.${e}.${k}",
      reason: "Template builds a form validation path from the engine loop variable.",
    },
    {
      snippet: "advanced.${e}.${k} collides",
      reason: "Template builds a form validation path from the engine loop variable.",
    },
  ],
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

function flaggedLines(text: string): { line: number; text: string }[] {
  const lines = text.split(/\r?\n/);
  const re = new RegExp(RAW_ERROR_MESSAGE.source, "g");
  const hits: { line: number; text: string }[] = [];
  const seen = new Set<number>();
  let currentLine = 1;
  let scanned = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) !== null) {
    for (let i = scanned; i < m.index; i++) if (text.charCodeAt(i) === 10) currentLine++;
    scanned = m.index;
    if (seen.has(currentLine)) continue;
    seen.add(currentLine);
    const raw = lines[currentLine - 1] ?? "";
    const trimmed = raw.trim();
    if (
      !trimmed ||
      trimmed.startsWith("//") ||
      trimmed.startsWith("*") ||
      trimmed.startsWith("/*") ||
      trimmed.startsWith("*/")
    ) {
      continue;
    }
    hits.push({ line: currentLine, text: raw });
  }
  return hits;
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
      "const { message } = e;",
      "const { message: msg } = err;",
      "const { code, message } = error;",
      "toast.error(String(e));",
      "setError(String(err));",
      "toast.error(`${e}`);",
      "{error && <span>{`${error}`}</span>}",
      "const raw = (e as any).message;",
      "const msg = err\n  .message;",
      "const issue = parseAdvancedIssue((err as unknown as ApiError).message);",
    ]) {
      expect(RAW_ERROR_MESSAGE.test(line), line).toBe(true);
    }
    for (const line of [
      "toast.error(errorText(e, 'Failed'));",
      "{errorText(query.error, 'Could not load.')}",
      "toast.error(describeError(e, 'Failed'));",
      "const msg = messageOf(e);",
      "const { message } = body;",
      "const { message } = response;",
      "toast.success(String(status));",
      "const label = `value ${status}`;",
    ]) {
      expect(RAW_ERROR_MESSAGE.test(line), line).toBe(false);
    }
  });

  it("has no raw error.message outside the allowlist", () => {
    const violations: string[] = [];
    const used = new Set<string>();
    for (const file of sourceFiles(SRC_ROOT)) {
      const rel = `src/${relative(SRC_ROOT, file).split(sep).join("/")}`;
      const entries = ALLOWLIST[rel] ?? [];
      for (const hit of flaggedLines(readFileSync(file, "utf8"))) {
        const entry = entries.find(({ snippet }) => hit.text.includes(snippet));
        if (entry) {
          used.add(`${rel} :: ${entry.snippet}`);
          continue;
        }
        violations.push(`${rel}:${hit.line}: ${hit.text.trim()}`);
      }
    }
    expect(violations, "raw error.message not in the guard allowlist").toEqual([]);
    const stale = Object.entries(ALLOWLIST).flatMap(([file, entries]) =>
      entries.map(({ snippet }) => `${file} :: ${snippet}`).filter((key) => !used.has(key)),
    );
    expect(stale, "stale allowlist entries to remove").toEqual([]);
  });

  it("documents every allowlist entry with a reason and a specific snippet", () => {
    for (const [file, entries] of Object.entries(ALLOWLIST)) {
      for (const { snippet, reason } of entries) {
        const label = `${file} :: ${snippet}`;
        expect(reason.trim(), label).not.toBe("");
        expect(snippet.trim().length, label).toBeGreaterThan(10);
        expect(snippet, label).not.toMatch(/^(?:e|err|error)\.message$/);
      }
    }
  });
});
