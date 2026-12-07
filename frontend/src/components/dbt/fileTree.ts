import type { DbtFileEntryDto, DbtGitStatusFlag } from "@/api/generated/model";

/** A node of the explorer: the API's flat list, rebuilt into a tree. */
export interface TreeNode {
  path: string;
  name: string;
  kind: "file" | "dir";
  /** Files: the git flag. Directories: `"•"` when something below changed. */
  flag: DbtGitStatusFlag | "•" | null;
  size: number | null;
  children: TreeNode[];
}

const ROOT = "";

export function parentDir(path: string): string {
  const i = path.lastIndexOf("/");
  return i < 0 ? ROOT : path.slice(0, i);
}

export function baseName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

export function joinPath(dir: string, name: string): string {
  return dir === ROOT ? name : `${dir}/${name}`;
}

/**
 * Rebuild the tree from the flat `files?recursive=true` list.
 *
 * - A parent the list leaves out (a path whose directory entry is missing) is
 *   made up, so no file is lost.
 * - Directories come before files, each group by name, case-insensitively.
 * - A directory holding a changed path carries the `•` flag (dbt Studio's dot).
 *   `D` entries are kept: a deleted file stays visible until it is committed.
 */
export function buildTree(entries: readonly DbtFileEntryDto[]): TreeNode[] {
  const byPath = new Map<string, TreeNode>();
  const roots: TreeNode[] = [];

  const ensureDir = (path: string): TreeNode => {
    const existing = byPath.get(path);
    if (existing) return existing;
    const node: TreeNode = { path, name: baseName(path), kind: "dir", flag: null, size: null, children: [] };
    byPath.set(path, node);
    attach(node);
    return node;
  };
  const attach = (node: TreeNode) => {
    const dir = parentDir(node.path);
    if (dir === ROOT) roots.push(node);
    else ensureDir(dir).children.push(node);
  };

  for (const e of entries) {
    const existing = byPath.get(e.path);
    if (existing) {
      // A made-up directory the list then names itself: keep the node, take its facts.
      if (e.kind === "dir") existing.flag = e.git_status ?? existing.flag;
      continue;
    }
    const node: TreeNode = {
      path: e.path,
      name: e.name || baseName(e.path),
      kind: e.kind,
      flag: e.git_status ?? null,
      size: e.size ?? null,
      children: [],
    };
    byPath.set(e.path, node);
    attach(node);
  }

  const settle = (nodes: TreeNode[]): boolean => {
    nodes.sort((a, b) => (a.kind === b.kind ? a.name.localeCompare(b.name, undefined, { sensitivity: "base" }) : a.kind === "dir" ? -1 : 1));
    let changed = false;
    for (const n of nodes) {
      if (n.kind === "dir") {
        const below = settle(n.children);
        if (below && n.flag === null) n.flag = "•";
        changed ||= below;
      } else if (n.flag !== null) {
        changed = true;
      }
    }
    return changed;
  };
  settle(roots);
  return roots;
}

/** The rows to draw: a node's children only when its directory is expanded. */
export function visibleRows(roots: readonly TreeNode[], expanded: ReadonlySet<string>): { node: TreeNode; depth: number }[] {
  const out: { node: TreeNode; depth: number }[] = [];
  const walk = (nodes: readonly TreeNode[], depth: number) => {
    for (const node of nodes) {
      out.push({ node, depth });
      if (node.kind === "dir" && expanded.has(node.path)) walk(node.children, depth + 1);
    }
  };
  walk(roots, 0);
  return out;
}

/** Every ancestor directory of `path`, outermost first: what to expand to reveal it. */
export function ancestors(path: string): string[] {
  const parts = path.split("/").slice(0, -1);
  return parts.map((_, i) => parts.slice(0, i + 1).join("/"));
}

/** `models/orders.sql` → `models/orders copy.sql`, then `copy 2`, … against the paths that exist. */
export function duplicateName(path: string, existing: ReadonlySet<string>): string {
  const dir = parentDir(path);
  const base = baseName(path);
  const dot = base.lastIndexOf(".");
  const stem = dot > 0 ? base.slice(0, dot) : base;
  const ext = dot > 0 ? base.slice(dot) : "";
  for (let n = 1; ; n++) {
    const candidate = joinPath(dir, `${stem} copy${n === 1 ? "" : ` ${n}`}${ext}`);
    if (!existing.has(candidate)) return candidate;
  }
}

/** dbt's own output folders at the project root: generated, never edited by hand (dbt Cloud dims them too). */
export const BUILD_DIRS: ReadonlySet<string> = new Set(["target", "logs"]);

export function isBuildPath(path: string): boolean {
  return BUILD_DIRS.has(path.split("/")[0]);
}

/**
 * A name the user typed for a new file or folder. By default one segment, no
 * traversal. With `allowPath` (a NEW file or folder) it may be a sub-path such
 * as `models/staging/x.sql`; the folders are created with the file. `..`,
 * `.`, empty segments, a leading `/` and backslashes stay refused.
 */
export function validateNewName(name: string, opts: { allowPath?: boolean } = {}): string | null {
  const n = name.trim();
  if (n === "") return "Enter a name.";
  if ([...n].some((c) => c.charCodeAt(0) < 32)) return "A name cannot contain control characters.";
  if (n.includes("\\")) return "Use / between folders, not a backslash.";
  if (n.startsWith("/")) return "Use a path inside the project: it cannot start with /.";
  if (!opts.allowPath && n.includes("/")) return "A name cannot contain a slash. Create folders one at a time.";
  const segments = n.split("/");
  if (segments.some((s) => s === "." || s === "..")) return "That name is not allowed: . and .. cannot appear in a path.";
  if (segments.some((s) => s.trim() === "")) return "A path cannot have an empty folder name or end with a slash.";
  return null;
}

export type EditorLanguage = "dbt-sql" | "yaml" | "markdown" | "csv" | "python" | "plaintext";

export function languageFor(path: string): EditorLanguage {
  const ext = baseName(path).toLowerCase().split(".").pop() ?? "";
  switch (ext) {
    case "sql": return "dbt-sql";
    case "yml":
    case "yaml": return "yaml";
    case "md": return "markdown";
    case "csv": return "csv";
    case "py": return "python";
    default: return "plaintext";
  }
}
