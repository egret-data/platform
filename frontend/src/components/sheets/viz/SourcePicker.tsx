import { useId, useState } from "react";

import type { CellRange, VizSource } from "@/api/generated/model";
import { tabKind } from "@/components/sheets/doc/docOps";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "@/components/ui/select";
import { MAX_RANGE_CELLS, formatA1Range, parseA1Range, vizSourceOf } from "./vizTabs";

interface SourcePickerProps {
  tabs: readonly { key: string; name: string; kind?: string }[];
  source: VizSource;
  writable: boolean;
  onChange: (source: VizSource) => void;
}

const fmt = (n: number) => n.toLocaleString("en-US");

/**
 * Where a chart reads from (spec §8): a data tab, a pivot, or a range of a sheet tab typed as `A1:D13` with "First row
 * is headers". Chart tabs are never a source. A source tab that is gone shows as unpicked.
 */
export function SourcePicker({ tabs, source, writable, onChange }: SourcePickerProps) {
  const id = useId();
  const current = vizSourceOf(source);
  const exists = tabs.some(t => t.key === current.key && tabKind(t) === (current.kind === "tab" ? "data" : current.kind === "pivot" ? "pivot" : "sheet"));
  const savedValue = exists ? `${current.kind}:${current.key}` : "";
  // A sheet picked a moment ago waits for its range before anything changes.
  const [pendingSheet, setPendingSheet] = useState<string | null>(null);
  const value = pendingSheet !== null ? `range:${pendingSheet}` : savedValue;
  const rangeSheet = pendingSheet ?? (exists && current.kind === "range" ? current.key : null);
  const savedRange = "range" in source && pendingSheet === null ? source.range : null;

  // Cells that were deleted have no address: the field is empty, and the old one may be typed again.
  const gone = savedRange?.gone === true;
  const savedText = savedRange && !gone ? formatA1Range(savedRange.range) : "";

  const data = tabs.filter(t => tabKind(t) === "data");
  const pivots = tabs.filter(t => tabKind(t) === "pivot");
  const sheets = tabs.filter(t => tabKind(t) === "sheet");

  const pick = (next: string) => {
    const at = next.indexOf(":");
    const kind = next.slice(0, at);
    const key = next.slice(at + 1);
    if (kind === "range") {
      setPendingSheet(key);
      return;
    }
    setPendingSheet(null);
    onChange(kind === "pivot" ? { pivot: key } : { tab: key });
  };

  return (
    <div className="flex flex-wrap items-end gap-3" data-name="chart-source">
      <div className="flex flex-col gap-1">
        <Label htmlFor={`${id}-source`} className="text-xs text-muted-foreground">
          Source
        </Label>
        <Select value={value} onValueChange={pick} disabled={!writable}>
          <SelectTrigger id={`${id}-source`} aria-label="Chart source" className="h-8 w-56">
            <SelectValue placeholder="Pick a source" />
          </SelectTrigger>
          <SelectContent>
            {data.length > 0 && (
              <SelectGroup>
                <SelectLabel>Data tabs</SelectLabel>
                {data.map(t => <SelectItem key={t.key} value={`tab:${t.key}`}>{t.name}</SelectItem>)}
              </SelectGroup>
            )}
            {pivots.length > 0 && (
              <SelectGroup>
                <SelectLabel>Pivots</SelectLabel>
                {pivots.map(t => <SelectItem key={t.key} value={`pivot:${t.key}`}>{t.name}</SelectItem>)}
              </SelectGroup>
            )}
            {sheets.length > 0 && (
              <SelectGroup>
                <SelectLabel>Sheet ranges</SelectLabel>
                {sheets.map(t => <SelectItem key={t.key} value={`range:${t.key}`}>{`${t.name} (a range)`}</SelectItem>)}
              </SelectGroup>
            )}
          </SelectContent>
        </Select>
      </div>
      {rangeSheet !== null && writable && (
        <RangeFields
          key={`${rangeSheet}:${savedText}:${pendingSheet ?? ""}`}
          savedText={savedText}
          headers={savedRange === null || gone ? null : (savedRange.headers ?? true)}
          onRange={range => {
            setPendingSheet(null);
            onChange({ range: { tab: rangeSheet, range, headers: savedRange?.headers ?? true } });
          }}
          onHeaders={headers => savedRange !== null && onChange({ range: { ...savedRange, headers } })}
        />
      )}
    </div>
  );
}

/** The range field and the headers switch; keyed by the saved range, so a new source starts them fresh. */
function RangeFields({ savedText, headers, onRange, onHeaders }: {
  savedText: string;
  /** `null` until a range is saved: the switch appears with it. */
  headers: boolean | null;
  onRange: (range: CellRange) => void;
  onHeaders: (headers: boolean) => void;
}) {
  const id = useId();
  const [text, setText] = useState(savedText);
  const [error, setError] = useState<string | null>(null);

  const commit = () => {
    const range = parseA1Range(text);
    if (range === null) {
      setError("Type a range such as A1:D13.");
      return;
    }
    const count = (range.r1 - range.r0 + 1) * (range.c1 - range.c0 + 1);
    if (count > MAX_RANGE_CELLS) {
      setError(`A chart can read at most ${fmt(MAX_RANGE_CELLS)} cells; this range has ${fmt(count)}.`);
      return;
    }
    setError(null);
    if (formatA1Range(range) !== savedText) onRange(range);
  };

  return (
    <>
      <div className="flex flex-col gap-1">
        <Label htmlFor={`${id}-range`} className="text-xs text-muted-foreground">
          Range
        </Label>
        <Input
          id={`${id}-range`}
          value={text}
          placeholder="A1:D13"
          aria-invalid={error !== null}
          aria-describedby={error !== null ? `${id}-range-error` : undefined}
          className="h-8 w-32 font-mono"
          onChange={event => {
            setText(event.target.value);
            setError(null);
          }}
          onBlur={() => text.trim() !== "" && commit()}
          onKeyDown={event => {
            if (event.key === "Enter") {
              event.preventDefault();
              commit();
            }
          }}
        />
      </div>
      {headers !== null && (
        <div className="flex items-center gap-2 pb-1.5">
          <Checkbox id={`${id}-headers`} checked={headers} onCheckedChange={checked => onHeaders(checked === true)} />
          <Label htmlFor={`${id}-headers`} className="text-sm">
            First row is headers
          </Label>
        </div>
      )}
      {error !== null && (
        <p id={`${id}-range-error`} role="alert" className="basis-full text-xs text-destructive">
          {error}
        </p>
      )}
    </>
  );
}
