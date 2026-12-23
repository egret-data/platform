import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { BorderPreset, BorderSide, BorderStyle } from "../../grid/sheet/types";
import { ColorPicker } from "./ColorPicker";

export const BORDER_PRESETS: { id: BorderPreset; label: string }[] = [
  { id: "all", label: "All borders" },
  { id: "outer", label: "Outer borders" },
  { id: "inner", label: "Inner borders" },
  { id: "horizontal", label: "Horizontal borders" },
  { id: "vertical", label: "Vertical borders" },
  { id: "top", label: "Top border" },
  { id: "bottom", label: "Bottom border" },
  { id: "left", label: "Left border" },
  { id: "right", label: "Right border" },
  { id: "none", label: "Clear borders" },
];

export const BORDER_STYLES: BorderStyle[] = ["thin", "medium", "thick", "dashed", "dotted", "double"];
export const DEFAULT_SIDE: BorderSide = { style: "thin", color: "#000000" };

/** Borders: a preset applies at once with the style and colour chosen here (one `borders` op). */
export function BorderPicker({ onApply }: { onApply: (preset: BorderPreset, side?: BorderSide) => void }) {
  const [style, setStyle] = useState<BorderStyle>("thin");
  const [color, setColor] = useState("#000000");
  return (
    <div role="group" aria-label="Borders" className="flex w-56 flex-col gap-2">
      <div className="grid grid-cols-2 gap-1">
        {BORDER_PRESETS.map(p => (
          <Button key={p.id} type="button" size="sm" variant="ghost" className="justify-start text-xs" onClick={() => (p.id === "none" ? onApply("none") : onApply(p.id, { style, color }))}>
            {p.label}
          </Button>
        ))}
      </div>
      <Select value={style} onValueChange={value => setStyle(value as BorderStyle)}>
        <SelectTrigger aria-label="Border style" className="h-7 text-xs">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {BORDER_STYLES.map(s => (
            <SelectItem key={s} value={s}>
              {s}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <ColorPicker label="Border colour" value={color} onPick={c => setColor(c ?? "#000000")} />
    </div>
  );
}
