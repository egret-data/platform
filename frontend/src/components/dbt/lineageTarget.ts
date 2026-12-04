import type { DbtLineageNodeDto } from "@/api/generated/model";

const FILE_TYPES = new Set(["model", "seed", "snapshot", "test"]);

/**
 * The repository file to open for a lineage node, or `null` when there is none.
 *
 * The server fills `original_file_path` (`null` until it can, and for nodes
 * with no file such as some sources). Without it we fall back, in order, to
 * `path` (relative to the dbt package, so a `models/` prefix may be missing)
 * and then to the one file named after the node. Anything ambiguous is `null`:
 * opening the wrong file is worse than saying there is none.
 */
export function resolveLineageFile(node: DbtLineageNodeDto, files: ReadonlySet<string>): string | null {
  const direct = node.original_file_path;
  if (direct) return direct;

  const rel = node.path;
  if (rel) {
    if (files.has(rel)) return rel;
    const suffix = `/${rel}`;
    const hits = [...files].filter((f) => f.endsWith(suffix));
    if (hits.length === 1) return hits[0];
  }

  if (FILE_TYPES.has(node.resource_type)) {
    const hits = [...files].filter((f) => {
      const base = f.slice(f.lastIndexOf("/") + 1);
      const dot = base.lastIndexOf(".");
      const ext = dot < 0 ? "" : base.slice(dot + 1);
      return dot > 0 && base.slice(0, dot) === node.name && ["sql", "py", "csv"].includes(ext);
    });
    if (hits.length === 1) return hits[0];
  }
  return null;
}
