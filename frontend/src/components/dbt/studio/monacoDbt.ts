import type { Monaco } from "@monaco-editor/react";
import { registerDbtAssist } from "./monacoAssist";

let registered = false;

const KEYWORDS = [
  "select", "from", "where", "group", "by", "order", "having", "limit", "offset", "join", "left", "right", "inner",
  "outer", "full", "cross", "on", "using", "as", "with", "union", "all", "distinct", "case", "when", "then", "else",
  "end", "and", "or", "not", "in", "is", "null", "like", "between", "exists", "over", "partition", "asc", "desc",
  "true", "false", "cast", "interval", "create", "table", "view", "insert", "into", "values", "update", "delete",
];

/**
 * Prepare Monaco for the Studio, once per page load: a `dbt-sql` language that
 * colours SQL and the Jinja around it (`{{ ref('x') }}`, `{% if %}`, `{# #}`),
 * and the shared YAML language service. Monaco's own `sql` knows no Jinja: it
 * would paint `{{ ref('orders') }}` as a broken string.
 *
 * Token names are Monaco's stock ones (`tag`, `type`, `comment`…), so both
 * built-in themes colour them and no theme has to be defined here.
 */
export function setupDbtMonaco(monaco: Monaco): void {
  if (registered) return;
  registered = true;
  monaco.languages.register({ id: "dbt-sql", extensions: [".sql"], aliases: ["dbt SQL"] });
  monaco.languages.setLanguageConfiguration("dbt-sql", {
    comments: { lineComment: "--", blockComment: ["/*", "*/"] },
    brackets: [["(", ")"], ["[", "]"], ["{", "}"]],
    autoClosingPairs: [
      { open: "(", close: ")" }, { open: "[", close: "]" }, { open: "{", close: "}" },
      { open: "'", close: "'", notIn: ["string", "comment"] },
      { open: '"', close: '"', notIn: ["string"] },
    ],
  });
  monaco.languages.setMonarchTokensProvider("dbt-sql", {
    defaultToken: "",
    ignoreCase: true,
    keywords: KEYWORDS,
    tokenizer: {
      root: [
        [/\{#/, "comment", "@jinjaComment"],
        [/\{\{-?/, { token: "tag", next: "@jinja" }],
        [/\{%-?/, { token: "tag", next: "@jinja" }],
        [/--.*$/, "comment"],
        [/\/\*/, "comment", "@blockComment"],
        [/'([^'\\]|\\.)*'/, "string"],
        [/"[^"]*"/, "identifier"],
        [/\d+(\.\d+)?/, "number"],
        [/[a-z_$][\w$]*/, { cases: { "@keywords": "keyword", "@default": "identifier" } }],
      ],
      jinja: [
        [/-?\}\}/, { token: "tag", next: "@pop" }],
        [/-?%\}/, { token: "tag", next: "@pop" }],
        [/'([^'\\]|\\.)*'|"([^"\\]|\\.)*"/, "string"],
        [/\d+(\.\d+)?/, "number"],
        [/\b(if|elif|else|endif|for|endfor|in|set|macro|endmacro|call|endcall|block|endblock|do|not|and|or|is)\b/, "keyword"],
        [/[a-z_]\w*/, "type"],
      ],
      jinjaComment: [
        [/#\}/, "comment", "@pop"],
        [/[^#]+|#/, "comment"],
      ],
      blockComment: [
        [/\*\//, "comment", "@pop"],
        [/[^*]+|\*/, "comment"],
      ],
    },
  });
  registerDbtAssist(monaco);
  // The YAML language service is its own chunk: loaded now, used when a .yml opens.
  void import("@/components/workflows/editor/monacoYaml").then((m) => m.ensureYaml(monaco));
}
