import type { DbtIndexColumnDto, DbtIndexMacroDto, DbtManifestIndexDto } from "@/api/generated/model";
import type { DefinitionTarget } from "./jinjaContext";

/** A `ref()`-able node: a model, seed or snapshot. */
export interface RefEntry {
  name: string;
  resourceType: string;
  package: string | null;
  path: string | null;
  schema: string | null;
  columns: DbtIndexColumnDto[];
}

export interface SourceEntry {
  package: string | null;
  source: string;
  table: string;
  path: string | null;
  schema: string | null;
  columns: DbtIndexColumnDto[];
}

export interface MacroEntry extends DbtIndexMacroDto {
  /** 0 = the project's own, 1 = an installed package, 2 = dbt/egret built-ins. */
  rank: 0 | 1 | 2;
}

/** The index shaped for the editor: lookups by name instead of one flat list. */
export interface IndexView {
  refs: RefEntry[];
  sources: SourceEntry[];
  macros: MacroEntry[];
  /** The project's own package: the one most models belong to. Everything else lives under `dbt_packages/`. */
  project: string | null;
}

const REFABLE = new Set(["model", "seed", "snapshot"]);
const BUILTIN_PACKAGES = new Set(["dbt", "egret"]);

/**
 * `source.<package>.<source>.<table>` → its two names. dbt's node `name` is the table, so the
 * source is what sits between the package and that table: a dot inside either name stays inside it.
 * Without that shape, a `source.table` `name` is split at its first dot.
 */
function sourceNames(uniqueId: string, name: string): { package: string | null; source: string; table: string } | null {
  const parts = uniqueId.split(".");
  if (parts[0] === "source" && parts.length >= 4) {
    const rest = parts.slice(2).join(".");
    if (name && rest.endsWith(`.${name}`) && rest.length > name.length + 1) {
      return { package: parts[1], source: rest.slice(0, rest.length - name.length - 1), table: name };
    }
    return { package: parts[1], source: parts[2], table: parts.slice(3).join(".") };
  }
  const dot = name.indexOf(".");
  return dot > 0 ? { package: null, source: name.slice(0, dot), table: name.slice(dot + 1) } : null;
}

export function buildIndexView(index: DbtManifestIndexDto): IndexView {
  const refs: RefEntry[] = [];
  const sources: SourceEntry[] = [];
  const projectVotes = new Map<string, number>();
  for (const n of index.nodes) {
    if (REFABLE.has(n.resource_type)) {
      const pkg = n.unique_id.split(".")[1] ?? null;
      if (pkg) projectVotes.set(pkg, (projectVotes.get(pkg) ?? 0) + 1);
      refs.push({
        name: n.name,
        resourceType: n.resource_type,
        package: pkg,
        path: n.path ?? null,
        schema: n.schema ?? null,
        columns: n.columns,
      });
    } else if (n.resource_type === "source") {
      const names = sourceNames(n.unique_id, n.name);
      if (names) sources.push({ ...names, path: n.path ?? null, schema: n.schema ?? null, columns: n.columns });
    }
  }
  // The project's own package is the one most models belong to; its macros come first.
  let project: string | null = null;
  let best = 0;
  for (const [pkg, count] of projectVotes) {
    if (count > best) {
      project = pkg;
      best = count;
    }
  }
  const macros: MacroEntry[] = index.macros
    .map((m) => ({ ...m, rank: (m.package === project ? 0 : BUILTIN_PACKAGES.has(m.package) ? 2 : 1) as 0 | 1 | 2 }))
    .sort((a, b) => a.rank - b.rank || a.name.localeCompare(b.name));
  refs.sort((a, b) => a.name.localeCompare(b.name));
  sources.sort((a, b) => a.source.localeCompare(b.source) || a.table.localeCompare(b.table));
  return { refs, sources, macros, project };
}

export const sourceNameList = (v: IndexView): string[] => [...new Set(v.sources.map((s) => s.source))];
export const tablesOfSource = (v: IndexView, source: string): SourceEntry[] => v.sources.filter((s) => s.source === source);

export function findRef(v: IndexView, name: string, pkg: string | null): RefEntry | null {
  return v.refs.find((r) => r.name === name && (pkg === null || r.package === pkg)) ?? null;
}

export function findSource(v: IndexView, source: string, table: string): SourceEntry | null {
  return v.sources.find((s) => s.source === source && s.table === table) ?? null;
}

/** The project's macro wins over an installed package's of the same name. */
export function findMacro(v: IndexView, name: string, pkg: string | null): MacroEntry | null {
  return v.macros.find((m) => m.name === name && (pkg === null || m.package === pkg)) ?? null;
}

/**
 * The repository file for an index `path`. dbt reports it relative to the package, so a `models/`
 * prefix may be missing: take an exact match, else the one file that ends with it. Ambiguous is
 * `null` (opening the wrong file is worse than saying there is none).
 *
 * A node of an installed package (`pkg` set, not the project's own) lives under
 * `dbt_packages/<pkg>/`: its path is looked up there only, never among the project's own files,
 * where a same-named relative path (`macros/utils.sql`) is a different file.
 */
export function resolveIndexPath(path: string | null, files: ReadonlySet<string>, pkg: string | null = null): string | null {
  if (!path) return null;
  if (pkg) {
    const root = `dbt_packages/${pkg}/`;
    const inPackage = path.startsWith(root) ? path : root + path.replace(/^\//, "");
    if (files.has(inPackage)) return inPackage;
    const suffix = `/${path}`;
    const hits = [...files].filter((f) => f.startsWith(root) && f.endsWith(suffix));
    return hits.length === 1 ? hits[0] : null;
  }
  if (files.has(path)) return path;
  const suffix = `/${path}`;
  const hits = [...files].filter((f) => f.endsWith(suffix));
  return hits.length === 1 ? hits[0] : null;
}

export type DefinitionResult = { ok: true; path: string } | { ok: false; message: string };

/** Where go-to-definition goes: a file in the repository, or a short sentence saying why not. */
export function resolveDefinition(
  view: IndexView | null,
  target: DefinitionTarget,
  files: ReadonlySet<string>,
): DefinitionResult {
  if (!view) {
    return { ok: false, message: "Go to definition needs the project's manifest. Run dbt parse or compile first." };
  }
  let label: string;
  let path: string | null;
  let found: boolean;
  // Set for a node of an installed package; null for the project's own (and when the index does not say).
  let pkg: string | null;
  if (target.kind === "ref") {
    const e = findRef(view, target.name, target.package);
    label = `ref('${target.name}')`;
    found = e !== null;
    path = e?.path ?? null;
    pkg = e && e.package !== view.project ? e.package : null;
  } else if (target.kind === "source") {
    const e = findSource(view, target.source, target.table);
    label = `source('${target.source}', '${target.table}')`;
    found = e !== null;
    path = e?.path ?? null;
    pkg = e && e.package !== view.project ? e.package : null;
  } else {
    const e = findMacro(view, target.name, target.package);
    label = `${target.package ? `${target.package}.` : ""}${target.name}`;
    found = e !== null;
    path = e?.path ?? null;
    // dbt and egret built-ins have no files here: only an installed package's macro maps to dbt_packages/.
    pkg = e && e.rank === 1 ? e.package : null;
  }
  if (!found) return { ok: false, message: `${label} is not in the manifest. Run dbt parse to refresh it.` };
  const file = resolveIndexPath(path, files, pkg);
  return file ? { ok: true, path: file } : { ok: false, message: `${label} has no file in this repository to open.` };
}
