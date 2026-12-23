import { useState, type ReactNode } from "react";
import { useDraggable } from "@dnd-kit/core";
import { Calendar, GripVertical, Hash, MoreHorizontal, ToggleLeft, Type } from "lucide-react";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import type { ColumnType } from "@/api/generated/model";
import type { PivotField, Zone } from "./pivotOps";

const TYPE_ICON: Record<ColumnType, { icon: ReactNode; name: string }> = {
  n: { icon: <Hash aria-hidden className="h-3.5 w-3.5" />, name: "Number" },
  s: { icon: <Type aria-hidden className="h-3.5 w-3.5" />, name: "Text" },
  b: { icon: <ToggleLeft aria-hidden className="h-3.5 w-3.5" />, name: "Yes/No" },
  d: { icon: <Calendar aria-hidden className="h-3.5 w-3.5" />, name: "Date" },
  ts: { icon: <Calendar aria-hidden className="h-3.5 w-3.5" />, name: "Date and time" },
};

const ZONES: { zone: Zone; label: string }[] = [
  { zone: "rows", label: "Rows" }, { zone: "cols", label: "Columns" },
  { zone: "values", label: "Values" }, { zone: "filters", label: "Filters" },
];

/** Case- and accent-insensitive, so "ngay" finds "Ngày" and "đơn" finds "Don"-less labels alike. */
function fold(s: string): string {
  return s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").replace(/đ/g, "d").replace(/Đ/g, "D").toLowerCase();
}

function FieldRow({ field, sourceName, canWrite, onAdd }: {
  field: PivotField; sourceName: string; canWrite: boolean; onAdd: (field: PivotField, zone: Zone) => void;
}) {
  const { attributes, listeners, setNodeRef, isDragging } = useDraggable({ id: `field:${field.id}`, disabled: !canWrite });
  const type = TYPE_ICON[field.type];
  const marks = [field.hidden ? `hidden in ${sourceName}` : "", field.masked ? "masked for you" : ""].filter(Boolean);
  return (
    <li ref={setNodeRef} data-field={field.id} style={{ opacity: isDragging ? 0.6 : 1 }}
      className="flex min-h-9 items-center gap-1 rounded-md px-1 text-sm hover:bg-muted/60">
      <span aria-hidden className="text-muted-foreground" title={type.name}>{type.icon}</span>
      <span className="sr-only">{type.name}</span>
      <span className="min-w-0 flex-1">
        <span className="block truncate">{field.label}</span>
        {marks.length > 0 && <span className="block truncate text-xs text-muted-foreground">{marks.join(" · ")}</span>}
      </span>
      {canWrite && (
        <>
          <button type="button" aria-label={`Drag ${field.label}`} {...attributes} {...listeners}
            className="flex size-6 cursor-grab items-center justify-center rounded text-muted-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            <GripVertical aria-hidden className="h-3.5 w-3.5" />
          </button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <button type="button" aria-label={`Field menu for ${field.label}`}
                className="flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                <MoreHorizontal aria-hidden className="h-3.5 w-3.5" />
              </button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {ZONES.map(({ zone, label }) => (
                <DropdownMenuItem key={zone} onSelect={() => onAdd(field, zone)}>Add to {label}</DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        </>
      )}
    </li>
  );
}

/**
 * The source tab's fields (spec §4.1): searchable, a type icon each, "hidden in <tab>" and "masked for you" marks.
 * Drag a row to a zone, or open its menu: "Add to Rows / Columns / Values / Filters" (the keyboard path).
 */
export function FieldList({ fields, sourceName, canWrite, onAdd }: {
  fields: readonly PivotField[];
  sourceName: string;
  canWrite: boolean;
  onAdd: (field: PivotField, zone: Zone) => void;
}) {
  // While an IME composes (Vietnamese Telex/VNI) the box holds half-typed text; filtering on it would hide fields
  // mid-word, so the list follows the committed text only.
  const [text, setText] = useState("");
  const [query, setQuery] = useState("");
  const [composing, setComposing] = useState(false);
  const shown = fields.filter((f) => fold(f.label).includes(fold(query.trim())) || fold(f.id).includes(fold(query.trim())));
  return (
    <section aria-label="Fields" className="flex min-h-0 flex-col gap-2">
      <h3 className="px-1 text-xs font-semibold uppercase tracking-wider text-muted-foreground">Fields</h3>
      <Input type="search" value={text} aria-label="Search fields" placeholder={`Search ${fields.length} fields…`}
        onChange={(e) => { setText(e.target.value); if (!composing) setQuery(e.target.value); }}
        onCompositionStart={() => setComposing(true)}
        onCompositionEnd={(e) => { setComposing(false); setQuery(e.currentTarget.value); }} />
      <ul className="flex max-h-48 flex-col gap-0.5 overflow-y-auto min-[769px]:max-h-[55vh]">
        {shown.map((f) => <FieldRow key={f.id} field={f} sourceName={sourceName} canWrite={canWrite} onAdd={onAdd} />)}
      </ul>
      {shown.length === 0 && <p className="px-1 text-xs text-muted-foreground">No field matches “{query.trim()}”.</p>}
    </section>
  );
}
