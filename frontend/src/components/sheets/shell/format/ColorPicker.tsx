import { useRef, useState, type KeyboardEvent } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { COLUMNS, isHexColor, PALETTE } from "./palette";

interface ColorPickerProps {
  /** Names the picker: "Text colour" or "Fill colour". */
  label: string;
  value: string | null;
  /** A colour, or null for Reset. */
  onPick: (color: string | null) => void;
}

/** A 10 x 6 palette (arrows walk it, Enter or a click picks), a custom `#rrggbb` field and Reset. */
export function ColorPicker({ label, value, onPick }: ColorPickerProps) {
  const cells = useRef<(HTMLButtonElement | null)[]>([]);
  const [custom, setCustom] = useState("");
  const [rover, setRover] = useState(0);
  const invalid = custom !== "" && !isHexColor(custom);

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const at = cells.current.indexOf(event.target as HTMLButtonElement);
    if (at === -1) return;
    const delta = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : event.key === "ArrowDown" ? COLUMNS : event.key === "ArrowUp" ? -COLUMNS : 0;
    if (delta === 0) return;
    const to = at + delta;
    if (to < 0 || to >= PALETTE.length) return;
    event.preventDefault();
    setRover(to);
    cells.current[to]?.focus();
  };

  return (
    <div role="group" aria-label={label} className="flex w-56 flex-col gap-2">
      <div role="grid" tabIndex={-1} aria-label={`${label} palette`} className="flex flex-col gap-0.5" onKeyDown={onKeyDown}>
        {Array.from({ length: PALETTE.length / COLUMNS }, (_, row) => (
          <div role="row" key={row} className="flex gap-0.5">
            {PALETTE.slice(row * COLUMNS, (row + 1) * COLUMNS).map((color, j) => {
              const i = row * COLUMNS + j;
              return (
                <button
                  key={i}
                  type="button"
                  role="gridcell"
                  ref={el => {
                    cells.current[i] = el;
                  }}
                  data-color={color}
                  aria-label={color}
                  aria-selected={value?.toLowerCase() === color}
                  tabIndex={i === rover ? 0 : -1}
                  onFocus={() => setRover(i)}
                  onClick={() => onPick(color)}
                  style={{ backgroundColor: color }}
                  className={cn("h-4 w-4 rounded-sm border border-border focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring", value?.toLowerCase() === color && "ring-2 ring-foreground")}
                />
              );
            })}
          </div>
        ))}
      </div>
      <div className="flex items-center gap-1">
        <Input aria-label="Custom colour" value={custom} onChange={e => setCustom(e.target.value)} placeholder="#rrggbb" aria-invalid={invalid ? true : undefined} className="h-7 text-xs" maxLength={7} />
        <Button type="button" size="sm" variant="secondary" aria-label="Apply colour" disabled={!isHexColor(custom)} onClick={() => onPick(custom.toLowerCase())}>
          Apply
        </Button>
      </div>
      <Button type="button" size="sm" variant="ghost" onClick={() => onPick(null)}>
        Reset
      </Button>
    </div>
  );
}
