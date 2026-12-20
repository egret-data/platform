import { useId } from "react";
import { useControlPlaneGovernanceBrowse } from "@/api/generated/control-plane-governance/control-plane-governance";
import type { BrowseItem, GovernanceCatalog } from "@/api/generated/model";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { TabError } from "@/routes/governance/tabParts";

export interface Picked {
  catalog?: string;
  schema?: string;
  table?: string;
}

/**
 * Catalog, then schema, then object (a table, view or materialized view),
 * each listed through the same browse read the Data tree uses. The choice is
 * the URL's: this component only reports a new one, and a value the URL names
 * that the list does not hold (still loading, or gone) is kept as an option so
 * a deep link never shows an empty picker.
 */
export function ObjectPicker({
  catalogs,
  value,
  onChange,
}: {
  catalogs: GovernanceCatalog[];
  value: Picked;
  onChange: (next: Picked) => void;
}) {
  const catalogId = catalogs.find((c) => c.name === value.catalog)?.id;
  const schemas = useControlPlaneGovernanceBrowse(catalogId ?? "", undefined, {
    query: { retry: false, enabled: catalogId !== undefined, staleTime: 30_000 },
  });
  const objects = useControlPlaneGovernanceBrowse(catalogId ?? "", { schema: value.schema ?? "" }, {
    query: { retry: false, enabled: catalogId !== undefined && !!value.schema, staleTime: 30_000 },
  });

  const names = (q: typeof schemas, kinds: BrowseItem["kind"][]) =>
    q.data?.status === 200 ? (q.data.data.items ?? []).filter((i) => kinds.includes(i.kind)).map((i) => i.name) : [];
  const notListed = (q: typeof schemas) => (q.data?.status === 200 ? q.data.data.notListed : null);

  return (
    <div className="space-y-2">
      <div className="grid gap-3 sm:grid-cols-3">
        <Field
          label="Catalog"
          value={value.catalog}
          options={catalogs.map((c) => c.name)}
          onChange={(catalog) => onChange({ catalog })}
        />
        <Field
          label="Schema"
          value={value.schema}
          options={names(schemas, ["schema"])}
          disabled={!value.catalog}
          onChange={(schema) => onChange({ catalog: value.catalog, schema })}
        />
        <Field
          label="Object"
          value={value.table}
          options={names(objects, ["table", "view", "materialized_view"])}
          disabled={!value.schema}
          onChange={(table) => onChange({ catalog: value.catalog, schema: value.schema, table })}
        />
      </div>
      {schemas.isError ? <TabError what="schemas" onRetry={() => void schemas.refetch()} /> : null}
      {objects.isError ? <TabError what="objects" onRetry={() => void objects.refetch()} /> : null}
      {notListed(schemas) ? <p className="text-sm text-muted-foreground">{notListed(schemas)!.detail}</p> : null}
      {notListed(objects) ? <p className="text-sm text-muted-foreground">{notListed(objects)!.detail}</p> : null}
    </div>
  );
}

function Field({
  label,
  value,
  options,
  disabled,
  onChange,
}: {
  label: string;
  value: string | undefined;
  options: string[];
  disabled?: boolean;
  onChange: (v: string) => void;
}) {
  const id = useId();
  const all = value && !options.includes(value) ? [value, ...options] : options;
  return (
    <div className="space-y-1">
      <Label htmlFor={id}>{label}</Label>
      <Select value={value ?? ""} onValueChange={onChange} disabled={disabled}>
        <SelectTrigger id={id} className="w-full" aria-label={label}>
          <SelectValue placeholder={`Choose a ${label.toLowerCase()}`} />
        </SelectTrigger>
        <SelectContent>
          {all.map((o) => (
            <SelectItem key={o} value={o}>
              {o}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}
