import type { SchemaColumn, SchemaIndex } from "./schemaIndex";
import type { TableRef } from "./sqlAliases";

/** The three names the columns endpoint needs for a `DESCRIBE`. */
export interface TableQuery {
  catalog: string;
  schema: string;
  table: string;
}

interface KnownTable {
  catalog: string;
  schema: string;
  table: string;
  parts: 2 | 3;
}

const lower = (s: string) => s.toLowerCase();

/**
 * Tables the Explorer has already listed. `tables` carries bare names and
 * qualified names beside it; column keys repeat the qualified forms. Only
 * the dotted entries describe a catalog/schema context.
 */
function knownTables(schema: SchemaIndex): KnownTable[] {
  const seen = new Map<string, KnownTable>();
  for (const key of [...schema.tables, ...Object.keys(schema.columnsByTable)]) {
    const parts = key.split(".");
    if (parts.length === 3) {
      const [catalog, sch, table] = parts;
      const id = `3:${lower(catalog)}.${lower(sch)}.${lower(table)}`;
      if (!seen.has(id)) seen.set(id, { catalog, schema: sch, table, parts: 3 });
    } else if (parts.length === 2) {
      const [sch, table] = parts;
      const id = `2:${lower(sch)}.${lower(table)}`;
      if (!seen.has(id)) seen.set(id, { catalog: "", schema: sch, table, parts: 2 });
    }
  }
  return [...seen.values()];
}

/** Columns already known for a table reference, matching a qualified or bare key. */
export function columnsForRef(ref: TableRef, schema: SchemaIndex): SchemaColumn[] | undefined {
  const cols = schema.columnsByTable;
  const parts = ref.parts.map(lower);
  const keys: string[] = [];
  if (parts.length >= 3) keys.push(parts.join("."), parts.slice(-2).join("."), parts[parts.length - 1]);
  else if (parts.length === 2) keys.push(parts.join("."), parts[1]);
  else keys.push(parts[0]);
  for (const key of keys) if (cols[key]) return cols[key];

  // The Explorer stores a loaded table under every form it knows; a test or a
  // future sink form may only have the fully-qualified key, so try a suffix.
  const matches: SchemaColumn[][] = [];
  for (const [key, value] of Object.entries(cols)) {
    if (!value) continue;
    const kp = key.toLowerCase().split(".");
    const matchesRef = parts.length === 1
      ? kp[kp.length - 1] === parts[0]
      : parts.length === 2
        ? kp.length >= 2 && kp[kp.length - 1] === parts[1] && kp[kp.length - 2] === parts[0]
        : kp.length >= 3 && kp[kp.length - 1] === parts[2] && kp[kp.length - 2] === parts[1] && kp[kp.length - 3] === parts[0];
    if (matchesRef) matches.push(value);
  }
  return matches.length === 1 ? matches[0] : undefined;
}

/**
 * Turn a table reference into the catalog/schema/table a `DESCRIBE` takes.
 * Missing catalog (a two-part `schema.table`) is recovered from the names the
 * Explorer has listed; Trino needs a catalog, so an unknown one returns null
 * rather than a request that must fail.
 */
export function resolveTableQuery(
  ref: TableRef,
  schema: SchemaIndex,
  engine?: string | null,
): TableQuery | null {
  const parts = ref.parts.map(lower);
  const known = knownTables(schema);

  if (parts.length >= 3) {
    const [catalog, sch, table] = parts.slice(-3);
    const hit = known.find((k) =>
      k.parts === 3 && lower(k.catalog) === catalog && lower(k.schema) === sch && lower(k.table) === table);
    const written = ref.parts.slice(-3);
    if (hit) return { catalog: hit.catalog, schema: hit.schema, table: hit.table };
    return { catalog: written[0], schema: written[1], table: written[2] };
  }

  if (parts.length === 2) {
    const [sch, table] = parts;
    const three = known.filter((k) => k.parts === 3 && lower(k.schema) === sch && lower(k.table) === table);
    if (three.length) {
      if (new Set(three.map((k) => lower(k.catalog))).size !== 1) return null;
      return { catalog: three[0].catalog, schema: three[0].schema, table: three[0].table };
    }
    const two = known.find((k) => k.parts === 2 && lower(k.schema) === sch && lower(k.table) === table);
    if (two) return { catalog: two.catalog, schema: two.schema, table: two.table };
    if (engine === "trino") return null;
    return { catalog: "", schema: ref.parts[0], table: ref.parts[1] };
  }

  if (parts.length === 1) {
    const table = parts[0];
    const three = known.filter((k) => k.parts === 3 && lower(k.table) === table);
    if (three.length) {
      if (new Set(three.map((k) => `${lower(k.catalog)}.${lower(k.schema)}`)).size !== 1) return null;
      return { catalog: three[0].catalog, schema: three[0].schema, table: three[0].table };
    }
    const two = known.filter((k) => k.parts === 2 && lower(k.table) === table);
    if (two.length) {
      if (new Set(two.map((k) => lower(k.schema))).size !== 1) return null;
      return { catalog: two[0].catalog, schema: two[0].schema, table: two[0].table };
    }
    return null;
  }

  return null;
}
